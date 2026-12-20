//! MCP host for ActForce sessions.
//!
//! Ported and adapted from Pi Star's `mcp_runtime.rs` (Apache-2.0). Unlike
//! Pi Star this reads only ActForce configuration:
//!
//! - `<ACTFORCE_DATA_ROOT>/agent/mcp.json` (or `$ACTFORCE_AGENT_DIR/mcp.json`)
//! - optional `ACTFORCE_MCP_CONFIG` override (one path, or a platform path list)
//!
//! The JSON format is `{ "servers": { "<name>": { "command", "args", "env",
//! "url", "headers", "enabled" } } }`. Legacy `mcpServers` is accepted on read
//! for compatibility, but only `servers` is documented for ActForce. MCP
//! credentials/config never go into session files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use quickpi_agent::agent_tool::AgentTool;
use quickpi_agent::error::AgentError;
use quickpi_agent::types::{AgentToolResult, TextContentOrImage, ToolResultPartial};
use quickpi_ai::types::{Schema, TextContent, Tool};
use quickpi_harness::types::HarnessTool;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio_util::sync::CancellationToken;

pub const PROTOCOL_VERSION: &str = "2024-11-05";
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
pub const MCP_CONFIG_ENV: &str = "ACTFORCE_MCP_CONFIG";

#[derive(Debug, Clone)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub server: String,
    pub tool: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerConfig {
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub enabled: bool,
}

impl ServerConfig {
    pub fn from_value(value: &Value) -> Self {
        let object = value.as_object();
        let string_map = |key: &str| {
            object
                .and_then(|object| object.get(key))
                .and_then(Value::as_object)
                .map(|map| {
                    map.iter()
                        .filter_map(|(key, value)| {
                            value.as_str().map(|value| (key.clone(), value.to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            command: object
                .and_then(|object| object.get("command"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            args: object
                .and_then(|object| object.get("args"))
                .and_then(Value::as_array)
                .map(|args| {
                    args.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            env: string_map("env"),
            url: object
                .and_then(|object| object.get("url"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            headers: string_map("headers"),
            enabled: object
                .and_then(|object| object.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(true),
        }
    }
}

fn parse_servers_json(text: &str) -> BTreeMap<String, ServerConfig> {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return BTreeMap::new();
    };
    let servers = value
        .get("servers")
        .or_else(|| value.get("mcpServers"))
        .and_then(Value::as_object);
    servers
        .map(|servers| {
            servers
                .iter()
                .map(|(name, value)| (name.clone(), ServerConfig::from_value(value)))
                .collect()
        })
        .unwrap_or_default()
}

/// Read and validate one `mcp.json` file. Malformed files are treated as empty
/// (the runtime logs a warning at connect time rather than breaking sessions).
pub fn read_servers(path: &Path) -> BTreeMap<String, ServerConfig> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    parse_servers_json(&text)
}

/// Config paths for a data root: `ACTFORCE_MCP_CONFIG` wins when set,
/// otherwise `<agent_dir>/mcp.json` (`<data_root>/agent/mcp.json` by default).
pub fn config_paths_for_data_root(data_root: &Path) -> Vec<PathBuf> {
    if let Some(value) = std::env::var_os(MCP_CONFIG_ENV).filter(|value| !value.is_empty()) {
        let paths: Vec<PathBuf> = std::env::split_paths(&value).collect();
        if !paths.is_empty() {
            return paths;
        }
    }
    let paths = quickpi::AgentPaths::resolve(data_root);
    vec![paths.agent_dir.join("mcp.json")]
}

/// Config paths for an explicit agent directory.
pub fn config_paths_for_agent_dir(agent_dir: &Path) -> Vec<PathBuf> {
    if let Some(value) = std::env::var_os(MCP_CONFIG_ENV).filter(|value| !value.is_empty()) {
        let paths: Vec<PathBuf> = std::env::split_paths(&value).collect();
        if !paths.is_empty() {
            return paths;
        }
    }
    vec![agent_dir.join("mcp.json")]
}

pub fn configured_servers_from_paths(paths: &[PathBuf]) -> BTreeMap<String, ServerConfig> {
    let mut servers = BTreeMap::new();
    for path in paths {
        servers.extend(read_servers(path));
    }
    servers.retain(|_, server| server.enabled && (server.command.is_some() || server.url.is_some()));
    servers
}

pub fn configured_servers_for_data_root(data_root: &Path) -> BTreeMap<String, ServerConfig> {
    configured_servers_from_paths(&config_paths_for_data_root(data_root))
}

/// Map an MCP server/tool pair to the harness tool name `mcp__<server>__<tool>`.
pub fn tool_name(server: &str, tool: &str) -> String {
    let sanitize = |value: &str| {
        value
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>()
    };
    format!("mcp__{}__{}", sanitize(server), sanitize(tool))
}

enum Transport {
    Stdio {
        _child: Child,
        stdin: ChildStdin,
        stdout: BufReader<ChildStdout>,
    },
    Http {
        client: reqwest::Client,
        url: String,
        headers: BTreeMap<String, String>,
    },
    #[cfg(test)]
    Mock(Arc<MockServer>),
}

#[cfg(test)]
struct MockServer {
    tools: Vec<Value>,
    calls: std::sync::Mutex<Vec<(String, Value)>>,
    fail_next: std::sync::atomic::AtomicBool,
}

struct Connection {
    server: String,
    transport: Transport,
    next_id: u64,
}

fn request_json(method: &str, id: u64, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

impl Connection {
    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let request = request_json(method, id, params.clone());
        match &mut self.transport {
            Transport::Stdio { stdin, stdout, .. } => {
                let mut line = request.to_string();
                line.push('\n');
                stdin.write_all(line.as_bytes()).await?;
                stdin.flush().await?;
                let expected_id = json!(id);
                tokio::time::timeout(REQUEST_TIMEOUT, async {
                    loop {
                        let mut line = String::new();
                        if stdout.read_line(&mut line).await? == 0 {
                            return Err(anyhow!("MCP server closed its stdout"));
                        }
                        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
                            continue;
                        };
                        if value.get("id") != Some(&expected_id) {
                            continue;
                        }
                        if let Some(error) = value.get("error") {
                            return Err(anyhow!(error.to_string()));
                        }
                        return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                    }
                })
                .await
                .map_err(|_| anyhow!("MCP request timed out"))?
            }
            Transport::Http {
                client,
                url,
                headers,
            } => {
                let mut request = client
                    .post(url.as_str())
                    .header("Accept", "application/json, text/event-stream")
                    .header("Content-Type", "application/json");
                for (key, value) in headers.iter() {
                    request = request.header(key.as_str(), value.as_str());
                }
                let response = tokio::time::timeout(
                    REQUEST_TIMEOUT,
                    request.json(&request_json(method, id, params)).send(),
                )
                .await
                .map_err(|_| anyhow!("MCP request timed out"))??;
                if !response.status().is_success() {
                    return Err(anyhow!("MCP HTTP {}", response.status()));
                }
                let text = response.text().await?;
                let value: Value =
                    if text.trim_start().starts_with("event:") || text.contains("data:") {
                        text.lines()
                            .filter_map(|line| line.strip_prefix("data:").map(str::trim))
                            .filter(|line| !line.is_empty())
                            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                            .find(|value| value.get("id") == Some(&json!(id)))
                            .unwrap_or(Value::Null)
                    } else {
                        serde_json::from_str(&text).unwrap_or(Value::Null)
                    };
                if let Some(error) = value.get("error") {
                    return Err(anyhow!(error.to_string()));
                }
                Ok(value.get("result").cloned().unwrap_or(Value::Null))
            }
            #[cfg(test)]
            Transport::Mock(server) => {
                if server
                    .fail_next
                    .swap(false, std::sync::atomic::Ordering::SeqCst)
                {
                    return Err(anyhow!("MCP connection disconnected"));
                }
                match method {
                    "initialize" => Ok(json!({"protocolVersion": PROTOCOL_VERSION})),
                    "tools/list" => Ok(json!({"tools": server.tools.clone()})),
                    "tools/call" => {
                        let tool = params
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                        server
                            .calls
                            .lock()
                            .unwrap()
                            .push((tool.clone(), arguments.clone()));
                        if tool == "fail" {
                            Ok(json!({
                                "isError": true,
                                "content": [{"type": "text", "text": "mock failure"}],
                            }))
                        } else {
                            Ok(json!({
                                "content": [{"type": "text", "text": format!("{tool}:{arguments}")}],
                            }))
                        }
                    }
                    other => Err(anyhow!("unsupported mock method {other}")),
                }
            }
        }
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        let notification = json!({"jsonrpc": "2.0", "method": method, "params": params});
        if let Transport::Stdio { stdin, .. } = &mut self.transport {
            let mut line = notification.to_string();
            line.push('\n');
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await?;
        }
        Ok(())
    }

    async fn initialize(&mut self) -> Result<()> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "actforce", "version": env!("CARGO_PKG_VERSION")},
            }),
        )
        .await?;
        self.notify("notifications/initialized", json!({})).await
    }

    async fn list_tools(&mut self) -> Result<Vec<Value>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let result = self
                .request(
                    "tools/list",
                    cursor
                        .as_ref()
                        .map_or_else(|| json!({}), |cursor| json!({"cursor": cursor})),
                )
                .await?;
            if let Some(items) = result.get("tools").and_then(Value::as_array) {
                tools.extend(items.iter().cloned());
            }
            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<String> {
        let result = self
            .request("tools/call", json!({"name": name, "arguments": arguments}))
            .await?;
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            let mut text = String::new();
            if let Some(content) = result.get("content").and_then(Value::as_array) {
                for block in content {
                    if let Some(value) = block.get("text").and_then(Value::as_str) {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(value);
                    }
                }
            }
            if text.is_empty() {
                text = result.to_string();
            }
            return Err(anyhow!(text));
        }
        let mut text = String::new();
        if let Some(content) = result.get("content").and_then(Value::as_array) {
            for block in content {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(value) = block.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(value);
                        }
                    }
                    _ => {}
                }
            }
        }
        if text.is_empty() {
            text = result.to_string();
        }
        Ok(text)
    }
}

pub struct McpRuntime {
    connections: tokio::sync::Mutex<Vec<Connection>>,
    servers: BTreeMap<String, ServerConfig>,
    cwd: PathBuf,
    pub tools: Vec<McpTool>,
}

impl McpRuntime {
    /// Connect the servers configured under `<data_root>/agent/mcp.json`.
    pub async fn connect_at_data_root(data_root: &Path, cwd: &Path) -> Self {
        let servers = configured_servers_for_data_root(data_root);
        Self::connect_servers(servers, cwd).await
    }

    /// Connect using the process-wide ActForce config.
    pub async fn connect_from_config(config: &crate::config::Config, cwd: &Path) -> Self {
        let paths = config_paths_for_agent_dir(&config.agent_paths.agent_dir);
        let servers = configured_servers_from_paths(&paths);
        Self::connect_servers(servers, cwd).await
    }

    /// Connect using explicit config paths (env override is not applied here).
    pub async fn connect_from_paths(paths: &[PathBuf], cwd: &Path) -> Self {
        let servers = configured_servers_from_paths(paths);
        Self::connect_servers(servers, cwd).await
    }

    async fn connect_servers(servers: BTreeMap<String, ServerConfig>, cwd: &Path) -> Self {
        let mut connections = Vec::new();
        let mut tools = Vec::new();
        for (server_name, server) in servers.iter() {
            let mut connection = match Self::open(server_name, server, cwd).await {
                Ok(connection) => connection,
                Err(error) => {
                    tracing::warn!(server = %server_name, %error, "MCP server did not connect");
                    continue;
                }
            };
            let list = match connection.list_tools().await {
                Ok(tools) => tools,
                Err(error) => {
                    tracing::warn!(server = %server_name, %error, "MCP tools/list failed");
                    continue;
                }
            };
            for tool in list {
                let Some(tool_id) = tool.get("name").and_then(Value::as_str).map(str::to_owned)
                else {
                    continue;
                };
                let description = tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let parameters = tool
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                tools.push(McpTool {
                    name: tool_name(server_name, &tool_id),
                    description,
                    parameters,
                    server: server_name.clone(),
                    tool: tool_id,
                });
            }
            connections.push(connection);
        }
        Self {
            connections: tokio::sync::Mutex::new(connections),
            servers,
            cwd: cwd.to_path_buf(),
            tools,
        }
    }

    async fn open(name: &str, server: &ServerConfig, cwd: &Path) -> Result<Connection> {
        let transport = if let Some(url) = &server.url {
            Transport::Http {
                client: reqwest::Client::builder()
                    .timeout(REQUEST_TIMEOUT)
                    .build()
                    .unwrap_or_default(),
                url: url.clone(),
                headers: server.headers.clone(),
            }
        } else {
            let command = server
                .command
                .as_ref()
                .ok_or_else(|| anyhow!("missing command"))?;
            let mut child = Command::new(command);
            child
                .args(&server.args)
                .current_dir(cwd)
                .envs(&server.env)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let mut child = child.spawn()?;
            let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
            let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
            Transport::Stdio {
                _child: child,
                stdin,
                stdout: BufReader::new(stdout),
            }
        };
        let mut connection = Connection {
            server: name.to_string(),
            transport,
            next_id: 0,
        };
        connection.initialize().await?;
        Ok(connection)
    }

    /// Reconnect one configured server and replace its live connection.
    pub async fn reconnect(&self, server_name: &str) -> Result<()> {
        let server = self
            .servers
            .get(server_name)
            .ok_or_else(|| anyhow!("Unknown MCP server: {server_name}"))?;
        let connection = Self::open(server_name, server, &self.cwd).await?;
        let mut connections = self.connections.lock().await;
        connections.retain(|connection| connection.server != server_name);
        connections.push(connection);
        Ok(())
    }

    /// Whether a live connection exists for the server.
    pub async fn is_connected(&self, server_name: &str) -> bool {
        self.connections
            .lock()
            .await
            .iter()
            .any(|connection| connection.server == server_name)
    }

    pub async fn call(&self, name: &str, arguments: Value) -> Result<String> {
        let Some(tool) = self.tools.iter().find(|tool| tool.name == name).cloned() else {
            return Err(anyhow!("Unknown MCP tool: {name}"));
        };
        let mut connections = self.connections.lock().await;
        if !connections
            .iter()
            .any(|connection| connection.server == tool.server)
        {
            if let Some(server) = self.servers.get(&tool.server) {
                if let Ok(connection) = Self::open(&tool.server, server, &self.cwd).await {
                    connections.push(connection);
                }
            }
        }
        let Some(index) = connections
            .iter()
            .position(|connection| connection.server == tool.server)
        else {
            return Err(anyhow!("MCP server is not connected: {}", tool.server));
        };
        let result = connections[index].call_tool(&tool.tool, arguments).await;
        // A broken transport is dropped so the next call can reconnect, and the
        // error itself is surfaced to the model.
        let broken = result
            .as_ref()
            .err()
            .map(|error| {
                let message = error.to_string();
                message.contains("closed its stdout")
                    || message.contains("Broken pipe")
                    || message.contains("connection")
            })
            .unwrap_or(false);
        if broken {
            connections.remove(index);
        }
        result
    }

    pub fn tool_schemas(&self) -> Vec<(String, String, Value)> {
        self.tools
            .iter()
            .map(|tool| {
                (
                    tool.name.clone(),
                    tool.description.clone(),
                    tool.parameters.clone(),
                )
            })
            .collect()
    }

    pub fn tool_names(&self) -> Vec<String> {
        self.tools.iter().map(|tool| tool.name.clone()).collect()
    }

    /// Wrap this runtime's MCP tools as QuickPI harness tools.
    pub fn harness_tools(self: &Arc<Self>) -> Vec<HarnessTool> {
        self.tools
            .iter()
            .map(|mcp_tool| {
                let schema = Tool {
                    name: mcp_tool.name.clone(),
                    description: mcp_tool.description.clone(),
                    parameters: Schema::new(mcp_tool.parameters.clone()),
                    constrained_sampling: None,
                };
                HarnessTool::new(Arc::new(McpHarnessTool {
                    schema,
                    runtime: Arc::clone(self),
                }))
            })
            .collect()
    }
}

struct McpHarnessTool {
    schema: Tool,
    runtime: Arc<McpRuntime>,
}

#[async_trait::async_trait]
impl AgentTool for McpHarnessTool {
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
        let text = self
            .runtime
            .call(&self.schema.name, params)
            .await
            .map_err(|error| AgentError::tool(error.to_string()))?;
        Ok(AgentToolResult {
            content: vec![TextContentOrImage::Text(TextContent {
                kind: Default::default(),
                text,
                text_signature: None,
            })],
            details: json!({ "mcp": true }),
            usage: None,
            added_tool_names: Vec::new(),
            terminate: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn reads_actforce_servers_format_and_filters_disabled() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("mcp.json");
        std::fs::write(
            &path,
            json!({
                "servers": {
                    "echo": {
                        "command": "echo-server",
                        "args": ["--stdio"],
                        "env": {"KEY": "value"},
                        "enabled": true
                    },
                    "remote": {
                        "url": "http://127.0.0.1:9999/mcp",
                        "headers": {"Authorization": "Bearer x"}
                    },
                    "off": {
                        "command": "ignored",
                        "enabled": false
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let servers = configured_servers_from_paths(&[path]);
        assert_eq!(servers.len(), 2);
        assert_eq!(servers["echo"].command.as_deref(), Some("echo-server"));
        assert_eq!(servers["echo"].args, vec!["--stdio"]);
        assert_eq!(servers["echo"].env["KEY"], "value");
        assert_eq!(servers["remote"].url.as_deref(), Some("http://127.0.0.1:9999/mcp"));
        assert_eq!(servers["remote"].headers["Authorization"], "Bearer x");
        assert!(!servers.contains_key("off"));
    }

    #[test]
    fn tool_names_are_sanitized() {
        assert_eq!(tool_name("my server", "read-file"), "mcp__my_server__read-file");
        assert_eq!(tool_name("demo", "search/docs"), "mcp__demo__search_docs");
    }

    fn mock_runtime(tools: Vec<Value>) -> (Arc<McpRuntime>, Arc<MockServer>) {
        let server = Arc::new(MockServer {
            tools,
            calls: std::sync::Mutex::new(Vec::new()),
            fail_next: AtomicBool::new(false),
        });
        let mut server_configs = BTreeMap::new();
        server_configs.insert(
            "demo".to_string(),
            ServerConfig {
                command: Some("mock".into()),
                ..ServerConfig::default()
            },
        );
        let tools: Vec<McpTool> = vec![
            McpTool {
                name: tool_name("demo", "echo"),
                description: "Echo tool".into(),
                parameters: json!({"type": "object", "properties": {"value": {"type": "string"}}}),
                server: "demo".into(),
                tool: "echo".into(),
            },
            McpTool {
                name: tool_name("demo", "fail"),
                description: "Failing tool".into(),
                parameters: json!({"type": "object"}),
                server: "demo".into(),
                tool: "fail".into(),
            },
        ];
        let runtime = Arc::new(McpRuntime {
            connections: tokio::sync::Mutex::new(vec![Connection {
                server: "demo".into(),
                transport: Transport::Mock(server.clone()),
                next_id: 0,
            }]),
            servers: server_configs,
            cwd: std::env::temp_dir(),
            tools,
        });
        (runtime, server)
    }

    #[tokio::test]
    async fn lists_and_calls_tools_through_mcp_transport() {
        let (runtime, server) = mock_runtime(vec![]);
        assert_eq!(
            runtime.tool_names(),
            vec![tool_name("demo", "echo"), tool_name("demo", "fail")]
        );
        let result = runtime
            .call(&tool_name("demo", "echo"), json!({"value": "hi"}))
            .await
            .unwrap();
        assert!(result.contains("echo:"), "{result}");
        assert!(result.contains("hi"), "{result}");
        assert_eq!(server.calls.lock().unwrap()[0].0, "echo");

        let error = runtime
            .call(&tool_name("demo", "fail"), json!({}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("mock failure"));
        let missing = runtime.call("mcp__nope__x", json!({})).await.unwrap_err();
        assert!(missing.to_string().contains("Unknown MCP tool"));
    }

    #[tokio::test]
    async fn harness_tools_call_the_runtime_and_surface_errors() {
        let (runtime, _server) = mock_runtime(vec![]);
        let tools = runtime.harness_tools();
        assert_eq!(tools.len(), 2);
        let echo = tools
            .iter()
            .find(|tool| tool.tool.schema().name == tool_name("demo", "echo"))
            .unwrap();
        let result = echo
            .tool
            .execute(
                "call-1",
                json!({"value": "hello"}),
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
        assert!(text.contains("hello"), "{text}");
        assert_eq!(result.details["mcp"], true);

        let fail = tools
            .iter()
            .find(|tool| tool.tool.schema().name == tool_name("demo", "fail"))
            .unwrap();
        let error = fail
            .tool
            .execute(
                "call-2",
                json!({}),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("mock failure"));
    }

    #[tokio::test]
    async fn broken_connection_is_dropped_for_next_call() {
        let (runtime, server) = mock_runtime(vec![]);
        server
            .fail_next
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let error = runtime
            .call(&tool_name("demo", "echo"), json!({}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("disconnected"));
        // The mock transport has no command to reopen, so the next call reports
        // a clean disconnected error rather than panicking.
        let error = runtime
            .call(&tool_name("demo", "echo"), json!({}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not connected") || error.to_string().contains("mock"));
    }
}
