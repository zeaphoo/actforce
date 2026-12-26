//! QuickPI feature modules: codemode, MCP, subagent profiles and subagent
//! runtime/tools, plus the shared tool-registry assembly that filters tools by
//! `actforce:tool-selection`, presets and read-only restrictions.
//!
//! This module is intentionally additive: ActForce's main runtime can call
//! [`build_feature_tools`] (or [`build_session_tools`]) when constructing a
//! session's harness tools without changing any existing runtime exports.

pub mod codemode_tool;
pub mod mcp_runtime;
pub mod subagent_runtime;
pub mod subagent_wake;
pub mod subagents;

pub use codemode_tool::{CodemodeTool, NestedEventSink};
pub use mcp_runtime::{McpRuntime, McpTool, ServerConfig as McpServerConfig};
pub use subagent_runtime::{
    RunInfo, RunStatus, StartRequest, SubagentController, SubagentResultSnapshot,
    SubagentWaitOutcome, WaitMode,
};
pub use subagent_wake::{
    SubagentWakeDispatcher, SUBAGENT_EVENTS_ENVELOPE_MARKER,
    SUBAGENT_WAKE_DEBOUNCE, MAX_PENDING_SUBAGENT_EVENTS,
};
pub use subagents::SubagentProfile;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use quickpi_harness::types::HarnessTool;
use parking_lot::RwLock;

use crate::agent_runtime::AgentRegistry;
use crate::sessions::custom::tool_selection_from_entries;
use crate::sessions::{read_session, ToolSelection};

/// Tools that can modify files or run commands. Read-only selections never
/// expose these to the model or to codemode scripts.
pub const WRITE_CAPABLE_TOOLS: [&str; 4] = ["bash", "powershell", "edit", "write"];
pub const READ_ONLY_TOOLS: [&str; 4] = ["read", "grep", "find", "ls"];
pub const PRESET_READONLY: &str = "readonly";
pub const PRESET_NONE: &str = "none";

const FEATURE_TOOL_NAMES: [&str; 9] = [
    "codemode",
    "Agent",
    "get_subagent_result",
    "get_subagent_results",
    "stop_subagent",
    crate::autonomy::roles::AUTONOMY_STATE_READ_TOOL,
    crate::autonomy::roles::AUTONOMY_STATE_UPDATE_TOOL,
    crate::autonomy::roles::AUTONOMY_REQUEST_NOTIFICATION_TOOL,
    crate::autonomy::roles::AUTONOMY_CONTROL_TOOL,
];
const FEATURE_RESUME_TOOL: &str = "resume";

#[derive(Debug, Clone, Default)]
pub struct ToolFilter {
    /// Explicit selection from `actforce:tool-selection` (or caller override).
    pub selection: Option<ToolSelection>,
    /// Whether write-capable tools must be hidden regardless of the allow-list.
    pub read_only: bool,
}

impl ToolFilter {
    pub fn from_selection(selection: Option<ToolSelection>) -> Self {
        let read_only = selection
            .as_ref()
            .map(|selection| {
                selection
                    .preset
                    .as_deref()
                    .map(|preset| matches!(preset.to_ascii_lowercase().as_str(), "readonly" | "read-only"))
                    .unwrap_or(false)
                    || is_read_only_selection(Some(selection.tools.as_slice()))
            })
            .unwrap_or(false);
        Self {
            selection,
            read_only,
        }
    }

    /// Read the effective selection from a session file. `active_override`
    /// wins over the file's selection when provided (used by callers that
    /// already resolved the session's active list).
    pub fn for_session(session_path: &Path, active_override: Option<&[String]>) -> Self {
        let file_selection = read_session(session_path)
            .ok()
            .and_then(|session| tool_selection_from_entries(&session.entries, session.leaf_id().as_deref()));
        let selection = match active_override {
            Some(active) => Some(ToolSelection {
                preset: file_selection.as_ref().and_then(|selection| selection.preset.clone()),
                tools: active.to_vec(),
            }),
            None => file_selection,
        };
        Self::from_selection(selection)
    }
}

pub fn is_read_only_selection(tools: Option<&[String]>) -> bool {
    tools.is_some_and(|names| {
        !names.is_empty()
            && !names
                .iter()
                .any(|name| WRITE_CAPABLE_TOOLS.contains(&name.as_str()))
    })
}

fn preset_read_only_names(available: &[String]) -> Vec<String> {
    let mut allowed = READ_ONLY_TOOLS
        .iter()
        .map(|name| name.to_string())
        .collect::<Vec<_>>();
    // codemode is safe under a read-only preset because it can only call the
    // active tools, which are themselves filtered to read-only names.
    if available.iter().any(|name| name == "codemode") {
        allowed.push("codemode".into());
    }
    allowed
}

/// Resolve the active tool names from an available set, applying preset,
/// explicit allow-list and read-only restrictions.
pub fn resolve_active_tools(available: &[String], filter: &ToolFilter) -> Vec<String> {
    let available_set: HashSet<&str> = available.iter().map(String::as_str).collect();
    let mut selected: Vec<String> = match &filter.selection {
        None => available.to_vec(),
        Some(selection) => {
            let preset = selection
                .preset
                .as_deref()
                .map(|preset| preset.trim().to_ascii_lowercase());
            match preset.as_deref() {
                Some(PRESET_NONE) => Vec::new(),
                Some("readonly" | "read-only") => {
                    if selection.tools.is_empty() {
                        preset_read_only_names(available)
                    } else {
                        selection.tools.clone()
                    }
                }
                Some("all" | "default" | "full" | "configured") => available.to_vec(),
                _ => {
                    // No preset: an explicit array is the allow-list. Per the
                    // custom-entry contract an empty array means "no tools".
                    selection.tools.clone()
                }
            }
        }
    };
    let read_only = filter.read_only
        || filter
            .selection
            .as_ref()
            .and_then(|selection| selection.preset.as_deref())
            .is_some_and(|preset| matches!(preset.to_ascii_lowercase().as_str(), "readonly" | "read-only"));
    if read_only {
        selected.retain(|name| !WRITE_CAPABLE_TOOLS.contains(&name.as_str()));
        if let Some(selection) = &filter.selection {
            if selection
                .preset
                .as_deref()
                .is_some_and(|preset| matches!(preset.to_ascii_lowercase().as_str(), "readonly" | "read-only"))
            {
                let allowed: HashSet<&str> = READ_ONLY_TOOLS
                    .iter()
                    .copied()
                    .chain(std::iter::once("codemode"))
                    .collect();
                selected.retain(|name| allowed.contains(name.as_str()));
            }
        }
    }
    let mut seen = HashSet::new();
    selected
        .into_iter()
        .filter(|name| available_set.contains(name.as_str()))
        .filter(|name| seen.insert(name.clone()))
        .collect()
}

/// Tools to inject into a session. `tools` contains all constructed tools;
/// `active_tools` is the resolved allow-list for the harness.
pub struct ToolBundle {
    pub tools: Vec<HarnessTool>,
    pub names: Vec<String>,
    pub active_tools: Vec<String>,
    pub mcp: Option<Arc<McpRuntime>>,
    pub subagents: Option<Arc<SubagentController>>,
}

pub(crate) fn agent_dir_for_registry(registry: &AgentRegistry) -> PathBuf {
    registry
        .session_config
        .sessions_dir
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::CONFIG.agent_paths.agent_dir.clone())
}

fn is_feature_tool(name: &str) -> bool {
    name.starts_with("mcp__")
        || FEATURE_TOOL_NAMES.contains(&name)
        || name == FEATURE_RESUME_TOOL
}

/// Build a complete tool registry (built-ins + MCP + subagent + codemode) for a
/// session, filtered by the session's `actforce:tool-selection` (or the
/// optional explicit active-tool override).
pub async fn build_session_tools(
    registry: Arc<AgentRegistry>,
    cwd: &Path,
    session_path: &Path,
    active_tools: Option<&[String]>,
    event_sink: Option<NestedEventSink>,
) -> ToolBundle {
    // Built-in tools use the same confined environment as `quickpi::tools`.
    // The agent dir is included as a root so materialized skill files (and
    // other QuickPI resources) advertised in the system prompt are readable.
    let agent_dir = agent_dir_for_registry(&registry);
    let roots = quickpi::AllowedRoots::with(
        registry
            .extra_roots
            .iter()
            .cloned()
            .chain(std::iter::once(cwd.to_path_buf()))
            .chain(std::iter::once(session_path.to_path_buf()))
            .chain(std::iter::once(agent_dir.clone())),
    );
    let env = Arc::new(quickpi::AllowedEnv::new(cwd.to_path_buf(), Arc::new(roots)));
    let builtin = quickpi::tools::build_tools(env);
    let mut all_tools = builtin.tools;

    // MCP runtime: config lives in `<agent_dir>/mcp.json` (or env override).
    let config_paths = mcp_runtime::config_paths_for_agent_dir(&agent_dir);
    let mcp = if mcp_runtime::configured_servers_from_paths(&config_paths).is_empty() {
        None
    } else {
        let runtime = Arc::new(McpRuntime::connect_from_paths(&config_paths, cwd).await);
        all_tools.extend(runtime.harness_tools());
        Some(runtime)
    };

    // Subagent Agent tools bound to this parent session.
    let controller = subagent_runtime::SubagentController::with_agent_dir(
        &registry,
        agent_dir.clone(),
    );
    let subagent_tools = if subagents::builtins_enabled(&agent_dir) {
        subagent_runtime::harness_tools(Arc::clone(&controller), &registry, session_path.to_path_buf())
    } else {
        Vec::new()
    };
    all_tools.extend(subagent_tools);

    // Autonomy role tools are injected only when the session carries a hidden
    // `actforce:autonomy-role` claim that resolves to a live controller. Plain
    // sessions never see them.
    if let Some((agent_id, role)) =
        crate::autonomy::roles::session_role_claim(session_path)
    {
        if let Some(controller) = registry.autonomy_controller(&agent_id) {
            all_tools.extend(crate::autonomy::tools::harness_tools(
                role,
                agent_id,
                Arc::downgrade(&controller),
            ));
        }
    }

    let mut available: Vec<String> = all_tools
        .iter()
        .map(|tool| tool.tool.schema().name.clone())
        .collect();
    available.push("codemode".to_string());
    let filter = ToolFilter::for_session(session_path, active_tools);
    let active = resolve_active_tools(&available, &filter);

    // Codemode can call any tool visible to the model, except model-only
    // subagent controls (filtered inside CodemodeTool) and itself.
    let callable: Arc<Vec<(String, Arc<dyn quickpi_agent::AgentTool>)>> = Arc::new(
        all_tools
            .iter()
            .map(|tool| (tool.tool.schema().name.clone(), tool.tool.clone()))
            .collect(),
    );
    let active_lock = Arc::new(RwLock::new(active.clone()));
    let mut codemode = CodemodeTool::new(callable, active_lock).with_read_only(filter.read_only);
    if let Some(sink) = event_sink {
        codemode = codemode.with_event_sink(sink);
    }
    all_tools.push(HarnessTool::new(Arc::new(codemode)));

    let names: Vec<String> = all_tools
        .iter()
        .map(|tool| tool.tool.schema().name.clone())
        .collect();
    ToolBundle {
        tools: all_tools,
        names,
        active_tools: active,
        mcp,
        subagents: Some(controller),
    }
}

/// Build only the feature tools (MCP + subagent + codemode) for a session,
/// already filtered to the active selection. Returns an empty vec when none of
/// the feature tools are active.
///
/// Main-worker integration: easiest is to replace the built-in-only bundle with
/// [`build_session_tools`] so `tools` and `active_tools` stay consistent. If
/// the existing `quickpi::tools::build_tools` bundle is kept, append the result
/// of this function and extend `active_tools` with each returned schema name
/// (codemode still receives its own internal built-in callable list).
pub async fn build_feature_tools(
    registry: Arc<AgentRegistry>,
    cwd: &Path,
    session_path: &Path,
    active_tools: Option<&[String]>,
    event_sink: Option<NestedEventSink>,
) -> Vec<HarnessTool> {
    let bundle = build_session_tools(
        registry,
        cwd,
        session_path,
        active_tools,
        event_sink,
    )
    .await;
    let active: HashSet<String> = bundle.active_tools.iter().cloned().collect();
    bundle
        .tools
        .into_iter()
        .filter(|tool| {
            let name = tool.tool.schema().name.clone();
            is_feature_tool(&name) && active.contains(&name)
        })
        .collect()
}

/// Names of all feature tools in a bundle, for callers that need to update an
/// existing active-tool list when appending [`build_feature_tools`].
pub fn feature_tool_names(tools: &[HarnessTool]) -> Vec<String> {
    tools
        .iter()
        .map(|tool| tool.tool.schema().name.clone())
        .filter(|name| is_feature_tool(name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn readonly_preset_keeps_only_read_tools_and_codemode() {
        let available = names(&[
            "read", "bash", "edit", "write", "grep", "find", "ls", "codemode", "mcp__demo__x",
        ]);
        let filter = ToolFilter::from_selection(Some(ToolSelection {
            preset: Some("readonly".into()),
            tools: Vec::new(),
        }));
        let active = resolve_active_tools(&available, &filter);
        assert_eq!(active, names(&["read", "grep", "find", "ls", "codemode"]));
        assert!(filter.read_only);
    }

    #[test]
    fn explicit_selection_filters_and_strips_write_capable_when_readonly() {
        let available = names(&["read", "write", "bash", "grep", "Agent"]);
        let filter = ToolFilter::from_selection(Some(ToolSelection {
            preset: None,
            tools: names(&["read", "write", "Agent", "missing"]),
        }));
        let active = resolve_active_tools(&available, &filter);
        assert_eq!(active, names(&["read", "write", "Agent"]));

        let readonly = ToolFilter {
            selection: filter.selection.clone(),
            read_only: true,
        };
        let active = resolve_active_tools(&available, &readonly);
        assert_eq!(active, names(&["read", "Agent"]));
    }

    #[test]
    fn empty_selection_means_no_tools_and_no_selection_means_all() {
        let available = names(&["read", "write", "codemode"]);
        let none = ToolFilter::from_selection(Some(ToolSelection {
            preset: None,
            tools: Vec::new(),
        }));
        assert!(resolve_active_tools(&available, &none).is_empty());
        let all = ToolFilter::from_selection(None);
        assert_eq!(
            resolve_active_tools(&available, &all),
            names(&["read", "write", "codemode"])
        );
    }

    #[test]
    fn session_file_selection_is_read() {
        let temp = tempfile::tempdir().unwrap();
        let config = crate::sessions::SessionConfig::from_data_root(temp.path());
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = crate::sessions::create_session_file(&config, &cwd).unwrap();
        crate::sessions::append_tool_selection_entry(
            &path,
            &ToolSelection::new(names(&["read", "grep"]), None),
        )
        .unwrap();
        let filter = ToolFilter::for_session(&path, None);
        assert!(filter.read_only);
        assert_eq!(
            resolve_active_tools(&names(&["read", "write", "grep", "find"]), &filter),
            names(&["read", "grep"])
        );
        let override_filter = ToolFilter::for_session(&path, Some(&names(&["read", "write"])));
        assert_eq!(
            resolve_active_tools(&names(&["read", "write", "grep"]), &override_filter),
            names(&["read", "write"])
        );
    }

    #[test]
    fn feature_tool_names_are_identified() {
        assert!(is_feature_tool("codemode"));
        assert!(is_feature_tool("Agent"));
        assert!(is_feature_tool("get_subagent_result"));
        assert!(is_feature_tool("get_subagent_results"));
        assert!(is_feature_tool("resume"));
        assert!(is_feature_tool("mcp__demo__search"));
        assert!(!is_feature_tool("read"));
        let _ = json!({});
    }
    #[test]
    fn nested_wire_events_are_trimmed_and_codemode_calls_truncated() {
        use crate::agent_runtime::events::to_client_agent_event;
        let nested_start = json!({
            "type": "tool_execution_start",
            "toolCallId": "call-1/1",
            "toolName": "read",
            "parentToolCallId": "call-1",
            "args": {"path": "a"}
        });
        let projected = to_client_agent_event(nested_start).unwrap();
        assert_eq!(projected["parentToolCallId"], "call-1");
        assert!(projected.get("args").is_none());

        let nested_update = json!({
            "type": "tool_execution_update",
            "toolCallId": "call-1/1",
            "toolName": "read",
            "parentToolCallId": "call-1",
            "partialResult": {"content": [], "details": {}}
        });
        assert!(to_client_agent_event(nested_update).is_none());

        let nested_end = json!({
            "type": "tool_execution_end",
            "toolCallId": "call-1/1",
            "toolName": "read",
            "parentToolCallId": "call-1",
            "result": {"content": [{"type": "text", "text": "big"}]},
            "isError": false
        });
        let projected = to_client_agent_event(nested_end).unwrap();
        assert_eq!(projected["parentToolCallId"], "call-1");
        assert!(projected.get("result").is_none());

        let calls: Vec<Value> = (0..205)
            .map(|index| json!({"id": format!("call-1/{index}"), "name": "read"}))
            .collect();
        let update = json!({
            "type": "tool_execution_update",
            "toolCallId": "call-1",
            "toolName": "codemode",
            "partialResult": {"content": [], "details": {"calls": calls, "omittedCalls": 0}}
        });
        let projected = to_client_agent_event(update).unwrap();
        let details = &projected["partialResult"]["details"];
        assert_eq!(details["calls"].as_array().unwrap().len(), 200);
        assert_eq!(details["omittedCalls"], 5);
        assert_eq!(details["calls"][0]["id"], "call-1/5");
    }

    #[test]
    fn preset_none_and_all_resolve_as_expected() {
        let available = names(&["read", "write", "codemode", "Agent"]);
        let none = ToolFilter::from_selection(Some(ToolSelection {
            preset: Some("none".into()),
            tools: names(&["read"]),
        }));
        assert!(resolve_active_tools(&available, &none).is_empty());
        let all = ToolFilter::from_selection(Some(ToolSelection {
            preset: Some("all".into()),
            tools: Vec::new(),
        }));
        assert_eq!(
            resolve_active_tools(&available, &all),
            names(&["read", "write", "codemode", "Agent"])
        );
        let configured = ToolFilter::from_selection(Some(ToolSelection {
            preset: Some("configured".into()),
            tools: Vec::new(),
        }));
        assert_eq!(
            resolve_active_tools(&available, &configured),
            names(&["read", "write", "codemode", "Agent"])
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn build_session_tools_wires_and_filters_feature_tools() {
        use sqlx::sqlite::SqlitePoolOptions;
        let temp = tempfile::tempdir().unwrap();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("agent").join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = crate::agent_runtime::AgentRegistry::new(config, pool, Vec::new());
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path =
            crate::sessions::create_session_file(&registry.session_config, &cwd).unwrap();

        let bundle = build_session_tools(Arc::clone(&registry), &cwd, &path, None, None).await;
        for expected in [
            "read",
            "write",
            "codemode",
            "Agent",
            "get_subagent_result",
            "get_subagent_results",
            "stop_subagent",
            "resume",
        ] {
            assert!(bundle.names.iter().any(|name| name == expected), "missing {expected}");
            assert!(bundle.active_tools.iter().any(|name| name == expected), "inactive {expected}");
        }
        let feature = build_feature_tools(Arc::clone(&registry), &cwd, &path, None, None).await;
        let feature_names: Vec<String> = feature
            .iter()
            .map(|tool| tool.tool.schema().name.clone())
            .collect();
        assert!(feature_names.iter().any(|name| name == "codemode"));
        assert!(feature_names.iter().any(|name| name == "Agent"));
        assert!(!feature_names.iter().any(|name| name == "read"));

        crate::sessions::append_tool_selection_entry(
            &path,
            &ToolSelection {
                preset: Some("readonly".into()),
                tools: Vec::new(),
            },
        )
        .unwrap();
        let readonly = build_session_tools(Arc::clone(&registry), &cwd, &path, None, None).await;
        assert_eq!(
            readonly.active_tools,
            names(&["read", "grep", "find", "ls", "codemode"])
        );
        let readonly_feature =
            build_feature_tools(Arc::clone(&registry), &cwd, &path, None, None).await;
        let names_only: Vec<String> = readonly_feature
            .iter()
            .map(|tool| tool.tool.schema().name.clone())
            .collect();
        assert_eq!(names_only, names(&["codemode"]));
    }

}
