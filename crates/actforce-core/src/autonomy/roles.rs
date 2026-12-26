//! Role configuration for an autonomy agent: system prompts, tool
//! allow-lists, role custom entries and wake-prompt construction.
//!
//! Each role lives in its own QuickPI session. The role entry
//! (`actforce:autonomy-role`) is a hidden custom entry: projection only
//! includes `actforce:process` custom entries, so role metadata never enters
//! the model context or transcript projection.

use std::path::Path;

use anyhow::Result;
use serde_json::{json, Value};

use crate::sessions::custom::{
    append_custom_entry, custom_entries_from_slice, AUTONOMY_ROLE_CUSTOM_TYPE,
};
use crate::sessions::{read_session, ToolSelection};

use super::controller::AutonomyAgentOptions;
use super::events::AutonomyEvent;
use super::state::{AutonomyRole, AutonomyState};

pub const AUTONOMY_STATE_READ_TOOL: &str = "autonomy_state_read";
pub const AUTONOMY_STATE_UPDATE_TOOL: &str = "autonomy_state_update";
pub const AUTONOMY_REQUEST_NOTIFICATION_TOOL: &str = "autonomy_request_notification";
pub const AUTONOMY_CONTROL_TOOL: &str = "autonomy_control";

pub const AUTONOMY_TOOL_NAMES: [&str; 4] = [
    AUTONOMY_STATE_READ_TOOL,
    AUTONOMY_STATE_UPDATE_TOOL,
    AUTONOMY_REQUEST_NOTIFICATION_TOOL,
    AUTONOMY_CONTROL_TOOL,
];
/// Hidden custom entry persisting the shared per-agent role defaults.
pub const AUTONOMY_OPTIONS_CUSTOM_TYPE: &str = "actforce:autonomy-options";

/// System prompt for one autonomy role session.
pub fn role_system_prompt(role: AutonomyRole) -> &'static str {
    match role {
        AutonomyRole::Interaction => {
            "You are the Interaction session of an autonomous ActForce agent (role: interaction).\n\
Responsibilities:\n\
- Respond to external user inputs and messages concisely and truthfully.\n\
- Clarify requirements and constraints; record confirmed goal, rules and a short interaction summary with autonomy_state_update.\n\
- Read the concise shared state via autonomy_state_read before answering status questions.\n\
- Handle user requests to pause, resume or stop the agent via autonomy_control.\n\
- Ask for an external notification only through autonomy_request_notification when appropriate.\n\
Boundaries:\n\
- Do not perform heavy work or modify files. bash, edit, write, codemode and subagents are not available to this role.\n\
- Raw execution logs are not part of your context; rely on shared state summaries and the trigger events provided.\n\
- Never write fields owned by the thinking or execution roles."
        }
        AutonomyRole::Thinking => {
            "You are the Thinking session of an autonomous ActForce agent (role: thinking).\n\
Responsibilities:\n\
- Work toward the shared goal: explore read-only, decompose the task and maintain the plan with autonomy_state_update.\n\
- Issue concrete execution directives through autonomy_state_update's execution.directive field.\n\
- Request user-facing progress updates through autonomy_request_notification.\n\
- Base decisions on the concise shared state and trigger events; do not request or rely on raw execution logs.\n\
Boundaries:\n\
- Read-only exploration only. Do not modify production files, run shell commands or launch subagents; those tools are not available.\n\
- Do not communicate directly with external users; route notifications through the interaction session.\n\
- Do not write goal, rules, interaction summary or execution results; those updates are rejected.\n\
- Do not start a turn without a trigger event or scheduled wake-up."
        }
        AutonomyRole::Execution => {
            "You are the Execution session of an autonomous ActForce agent (role: execution).\n\
Responsibilities:\n\
- Execute directives from the thinking session using the available work tools and subagents.\n\
- Use subagents (Agent, get_subagent_results, get_subagent_result, stop_subagent, resume) for parallel or delegated work.\n\
- Report concise results, failures or blockers back through autonomy_state_update (execution.status, result, error, blocked, blockedReason, attempts).\n\
- Request user-facing notifications through autonomy_request_notification when the interaction session should surface information.\n\
Boundaries:\n\
- Do not reply directly to external users and do not write other roles' sessions.\n\
- Do not modify goal, rules, plan, interaction summary or execution.directive; those updates are rejected.\n\
- Keep summaries concise; raw tool output stays in your own session transcript."
        }
    }
}

/// Tool allow-list written into each role session's `actforce:tool-selection`.
pub fn role_allowed_tools(role: AutonomyRole) -> Vec<String> {
    let mut tools: Vec<&str> = match role {
        AutonomyRole::Interaction => vec![
            "read",
            "grep",
            "find",
            "ls",
            AUTONOMY_STATE_READ_TOOL,
            AUTONOMY_STATE_UPDATE_TOOL,
            AUTONOMY_REQUEST_NOTIFICATION_TOOL,
            AUTONOMY_CONTROL_TOOL,
        ],
        AutonomyRole::Thinking => vec![
            "read",
            "grep",
            "find",
            "ls",
            AUTONOMY_STATE_READ_TOOL,
            AUTONOMY_STATE_UPDATE_TOOL,
            AUTONOMY_REQUEST_NOTIFICATION_TOOL,
        ],
        AutonomyRole::Execution => vec![
            "read",
            "grep",
            "find",
            "ls",
            "bash",
            "powershell",
            "edit",
            "write",
            "codemode",
            "Agent",
            "get_subagent_result",
            "get_subagent_results",
            "stop_subagent",
            "resume",
            AUTONOMY_STATE_READ_TOOL,
            AUTONOMY_STATE_UPDATE_TOOL,
            AUTONOMY_REQUEST_NOTIFICATION_TOOL,
        ],
    };
    tools.sort_unstable();
    tools.dedup();
    tools.into_iter().map(str::to_owned).collect()
}

/// Apply shared channel `agent.tools` as a restriction on top of the role's
/// policy allow-list. A role can never gain a tool through shared defaults.
pub fn effective_role_tools(
    role: AutonomyRole,
    shared_tools: Option<&[String]>,
) -> Vec<String> {
    let mut tools = role_allowed_tools(role);
    if let Some(shared_tools) = shared_tools {
        let requested: std::collections::HashSet<&str> = shared_tools
            .iter()
            .map(|tool| tool.trim())
            .filter(|tool| !tool.is_empty())
            .collect();
        tools.retain(|tool| requested.contains(tool.as_str()));
    }
    tools
}

/// Write the hidden role claim entry into a role session file.
pub fn append_role_entry(path: &Path, agent_id: &str, role: AutonomyRole) -> Result<()> {
    append_custom_entry(
        path,
        AUTONOMY_ROLE_CUSTOM_TYPE,
        json!({
            "version": 1,
            "agentId": agent_id,
            "role": role.as_str(),
        }),
    )
}

/// Resolve `(agent_id, role)` from a session file's hidden role entry.
pub fn session_role_claim(path: &Path) -> Option<(String, AutonomyRole)> {
    let session = read_session(path).ok()?;
    role_claim_from_entries(&session.entries)
}

/// Resolve `(agent_id, role)` from loaded session entries.
pub fn role_claim_from_entries(entries: &[Value]) -> Option<(String, AutonomyRole)> {
    for entry in custom_entries_from_slice(entries, AUTONOMY_ROLE_CUSTOM_TYPE)
        .into_iter()
        .rev()
    {
        let Some(data) = entry.get("data") else {
            continue;
        };
        let agent_id = data
            .get("agentId")
            .or_else(|| data.get("agent_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        let role = data
            .get("role")
            .and_then(Value::as_str)
            .and_then(AutonomyRole::parse)?;
        return Some((agent_id.to_string(), role));
    }
    None
}

/// Append the role's tool selection entry.
pub fn append_role_tool_selection(path: &Path, role: AutonomyRole) -> Result<()> {
    append_role_tool_selection_with_tools(path, role, None)
}

/// Append the role's tool selection after applying shared tool restrictions.
pub fn append_role_tool_selection_with_tools(
    path: &Path,
    role: AutonomyRole,
    shared_tools: Option<&[String]>,
) -> Result<()> {
    crate::sessions::custom::append_tool_selection_entry(
        path,
        &ToolSelection {
            preset: None,
            tools: effective_role_tools(role, shared_tools),
        },
    )
}

/// Persist the shared per-agent role defaults in a role session file.
pub fn append_agent_options(path: &Path, options: &AutonomyAgentOptions) -> Result<()> {
    let data = serde_json::to_value(options)
        .map_err(|error| anyhow::anyhow!("serialize autonomy agent options: {error}"))?;
    append_custom_entry(path, AUTONOMY_OPTIONS_CUSTOM_TYPE, data)
}

/// Read the shared per-agent role defaults from session entries.
pub fn agent_options_from_entries(entries: &[Value]) -> Option<AutonomyAgentOptions> {
    for entry in custom_entries_from_slice(entries, AUTONOMY_OPTIONS_CUSTOM_TYPE)
        .into_iter()
        .rev()
    {
        let Some(data) = entry.get("data") else {
            continue;
        };
        if let Ok(options) = serde_json::from_value::<AutonomyAgentOptions>(data.clone()) {
            return Some(options);
        }
    }
    None
}

const EVENT_PAYLOAD_PROMPT_MAX_CHARS: usize = 2000;

/// Build the wake prompt for one role turn:
/// role system prompt + concise shared state view + trigger events.
/// Full role transcripts and raw logs are deliberately excluded.
pub fn build_wake_prompt(
    role: AutonomyRole,
    agent_id: &str,
    state: &AutonomyState,
    events: &[AutonomyEvent],
) -> String {
    build_wake_prompt_with_extra(role, agent_id, state, events, None)
}

/// Build the wake prompt with optional shared channel-agent instructions
/// appended to the role's built-in system prompt.
pub fn build_wake_prompt_with_extra(
    role: AutonomyRole,
    agent_id: &str,
    state: &AutonomyState,
    events: &[AutonomyEvent],
    extra_system_prompt: Option<&str>,
) -> String {
    let state_view = json!({
        "agentId": agent_id,
        "status": state.status.as_str(),
        "goal": state.goal,
        "rules": state.rules,
        "plan": state.plan,
        "execution": {
            "status": state.execution.status.as_str(),
            "directive": state.execution.directive,
            "result": state.execution.result,
            "error": state.execution.error,
            "blocked": state.execution.blocked,
            "blockedReason": state.execution.blocked_reason,
            "attempts": state.execution.attempts,
            "updatedAt": state.execution.updated_at,
        },
        "interactionSummary": state.interaction_summary,
        "nextThinkAt": state.next_think_at,
        "lastActivityAt": state.last_activity_at,
        "revision": state.revision,
    });

    let mut prompt = String::new();
    prompt.push_str(&format!("[Autonomy Role: {}]\n", role.as_str()));
    prompt.push_str(&format!("Agent: {agent_id}\n\n"));
    prompt.push_str("## Role instructions\n");
    prompt.push_str(role_system_prompt(role));
    if let Some(extra) = extra_system_prompt
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        prompt.push_str("\n\n## Shared agent instructions\n");
        prompt.push_str(extra);
    }
    prompt.push_str("\n\n## Shared state (concise)\n");
    prompt.push_str(
        &serde_json::to_string_pretty(&state_view).unwrap_or_else(|_| "{}".to_string()),
    );
    prompt.push_str("\n\n## Trigger events\n");
    if events.is_empty() {
        prompt.push_str("(none)\n");
    } else {
        for (index, event) in events.iter().enumerate() {
            prompt.push_str(&format!(
                "{}. [{}] kind={} source={} summary={}\n",
                index + 1,
                event.event_id,
                event.kind.as_str(),
                event.source.as_deref().unwrap_or("unknown"),
                event.summary
            ));
            if !event.payload.is_null() {
                let rendered = serde_json::to_string(&event.payload)
                    .unwrap_or_else(|_| event.payload.to_string());
                let rendered = truncate_text(&rendered, EVENT_PAYLOAD_PROMPT_MAX_CHARS);
                prompt.push_str(&format!("   payload: {rendered}\n"));
            }
        }
    }
    prompt.push_str(
        "\nUse the shared state as the source of truth. Act according to your role boundaries and keep replies concise.\n",
    );
    prompt
}

fn truncate_text(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}
