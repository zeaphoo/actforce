//! The full QuickPI tool set, wired to an ActForce-confined environment.
//!
//! Mirrors pi-star's `build_tools` (minus MCP and subagents, which the ActForce
//! adapter does not expose yet): read, write, edit, bash, grep, find, ls.

use std::sync::Arc;

use quickpi_harness::types::{HarnessTool, ToolReplay};
use quickpi_tools::tools::ExecutionToolContext;

use crate::env::AllowedEnv;

pub struct ToolBundle {
    pub tools: Vec<HarnessTool>,
    pub names: Vec<String>,
}

impl ToolBundle {
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

pub fn build_tools(env: Arc<AllowedEnv>) -> ToolBundle {
    let env: Arc<AllowedEnv> = env;
    let exec_env: Arc<dyn quickpi_tools::ExecutionEnv> = env.clone();
    let mutating_env: Arc<dyn quickpi_tools::MutatingEnv> = env;
    let context = ExecutionToolContext::new(exec_env, Some(mutating_env));

    // Read-only tools may be replayed after an interrupted run; the mutating
    // ones keep the upstream default (`Never`).
    let tools = vec![
        HarnessTool::new(quickpi_tools::create_read_tool(&context, None))
            .with_replay(ToolReplay::Safe),
        HarnessTool::new(quickpi_tools::create_grep_tool(&context, None))
            .with_replay(ToolReplay::Safe),
        HarnessTool::new(quickpi_tools::create_find_tool(&context, None))
            .with_replay(ToolReplay::Safe),
        HarnessTool::new(quickpi_tools::create_ls_tool(&context, None))
            .with_replay(ToolReplay::Safe),
        HarnessTool::new(quickpi_tools::create_bash_tool(&context, None)),
        HarnessTool::new(quickpi_tools::create_write_tool(&context)),
        HarnessTool::new(quickpi_tools::create_edit_tool(&context)),
    ];
    let names = tools
        .iter()
        .map(|tool| tool.tool.schema().name.clone())
        .collect();
    ToolBundle { tools, names }
}
