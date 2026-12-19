//! System prompt for ActForce's QuickPI sessions.
//!
//! pi-star composes a large prompt from `pi-star-core/src/prompt.rs` plus
//! skills/prompt-template/context-file resources. The adapter keeps the parts
//! that matter for a tool-calling coding session and adds ActForce's sandbox
//! rules; skills and `AGENTS.md` files are appended when present.

use std::fmt::Write as _;
use std::path::Path;

use quickpi_harness::skills::format_skills_for_system_prompt;
use quickpi_harness::types::Skill;

pub struct PromptInput<'a> {
    /// Tool working directory (per-conversation workspace).
    pub cwd: &'a Path,
    /// Names of the tools currently exposed to the model.
    pub tool_names: &'a [String],
    /// Skills loaded from `<agent_dir>/skills`.
    pub skills: &'a [Skill],
    /// `AGENTS.md` files, already read, in load order.
    pub context_files: &'a [(String, String)],
    /// Extra host instructions (appended last).
    pub extra: Option<&'a str>,
}

pub fn build_system_prompt(input: &PromptInput<'_>) -> String {
    let mut out = String::new();
    out.push_str(
        "You are the built-in assistant of ActForce (元力场), a single-user desktop product.\n\
         You complete tasks by calling tools: read files, search, run commands, and edit files.\n\
         Do not claim to have done something you did not verify with a tool.\n\n",
    );

    let _ = writeln!(out, "## Environment");
    let _ = writeln!(out, "- Working directory: {}", input.cwd.display());
    let _ = writeln!(out, "- Platform: {}", std::env::consts::OS);
    let _ = writeln!(
        out,
        "- Today: {}",
        chrono::Local::now().format("%Y-%m-%d")
    );
    let _ = writeln!(
        out,
        "- All paths are relative to the working directory unless absolute.\n"
    );

    let _ = writeln!(out, "## Tools");
    let _ = writeln!(
        out,
        "Available tools: {}. Use them actively; for example, read a file before editing it, \
         and run the project's tests after a change.",
        input.tool_names.join(", ")
    );
    out.push_str(
        "\nRules:\n\
         - Prefer `edit` for targeted changes and `write` only for new files or full rewrites.\n\
         - `grep`/`find`/`ls` are cheaper than reading whole trees; use them to locate code.\n\
         - `bash` runs in the working directory. Use it for builds, tests, git and scripts.\n\
         - Never run destructive host-level commands (privilege escalation, formatting disks, \
         killing system services). The bash guard blocks these and reports why.\n\
         - Only the working directory and its allowed roots are readable/writable; if a write \
         is denied, do not retry the same path.\n\
         - Batch independent tool calls in one turn; the harness runs them in parallel.\n\n",
    );

    let _ = writeln!(out, "## Output");
    out.push_str(
        "- Answer in the user's language.\n\
         - Lead with the outcome, then the details that matter; keep it short.\n\
         - When you changed files, list them and summarize the change, and mention how you \
         verified it (tests, build, command output).\n\
         - Use Markdown. Do not wrap the entire answer in a code block.\n",
    );

    if !input.context_files.is_empty() {
        out.push_str("\n## Project instructions\n");
        for (path, content) in input.context_files {
            let _ = writeln!(out, "\n<agents_md path=\"{path}\">\n{}\n</agents_md>", content.trim());
        }
    }

    let skills = format_skills_for_system_prompt(input.skills);
    if !skills.is_empty() {
        out.push('\n');
        out.push_str(&skills);
        out.push('\n');
    }

    if let Some(extra) = input.extra.filter(|value| !value.trim().is_empty()) {
        out.push_str("\n## Additional instructions\n");
        out.push_str(extra.trim());
        out.push('\n');
    }

    out
}
