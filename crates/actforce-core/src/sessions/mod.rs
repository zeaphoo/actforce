//! ActForce v3 JSONL session storage.
//!
//! This module ports the durable session layer from Pi Star
//! (`session.rs`, `agent/session_store.rs`, `session_index.rs`) onto the
//! vendored `quickpi-harness` session traits and ActForce's data layout:
//!
//! ```text
//! <ACTFORCE_DATA_ROOT>/agent/sessions/<encoded-cwd>/<timestamp>_<sessionId>.jsonl
//! <ACTFORCE_DATA_ROOT>/cache/session-index.json
//! ```
//!
//! The session file is the source of truth. The index is only a mtime/size
//! cache, and every helper in this module tolerates unknown entry types and
//! corrupt JSONL lines without breaking the rest of the transcript.

pub mod codec;
pub mod custom;
pub mod fork;
pub mod index;
pub mod projection;
pub mod repair;
pub mod repo_ops;
pub mod store;

use std::path::{Component, Path, PathBuf};

pub use codec::{
    append_leaf_pointer, append_lines, entry_parent_id, entry_type, entry_id, format_time,
    message_text, ms_to_iso, new_entry, parse_iso_ms, parse_timestamp, read_header, read_session,
    short_id, Entry, SessionHeader, LEAF_POINTER_TYPE,
};
pub use custom::{
    append_backend_entry, append_checkpoint_entry, append_custom_chain, append_custom_entry,
    append_custom_message_entry, append_process_entry, append_subagent_event,
    append_subagent_event_ack, append_subagent_notification, append_subagent_result,
    append_subagent_status, append_tool_selection_entry, backend_from_entries,
    checkpoint_baseline, checkpoint_message_for, checkpoint_next_turn, checkpoint_records,
    custom_entries, is_autonomy_role_type, is_backend_type, is_checkpoints_type, is_process_type,
    is_subagent_event_ack_type, is_subagent_event_type, is_subagent_meta_type,
    is_subagent_notification_type, is_subagent_result_type, is_subagent_status_type,
    is_tool_selection_type, pending_subagent_events, pending_subagent_events_from_entries,
    session_backend, set_session_backend, subagent_event_acked, subagent_event_acks,
    subagent_event_acks_from_entries, subagent_events, subagent_events_from_entries,
    tool_selection_from_entries, truncate_subagent_event_text, turn_checkpoints_from_entries,
    CheckpointFileChange, CheckpointKind, CheckpointRecord, ProcessStatusData,
    SubagentEventAckData, SubagentEventData, SubagentNotificationData, SubagentResultData,
    SubagentStatusData, ToolSelection, AUTONOMY_ROLE_CUSTOM_TYPE, BACKEND_CUSTOM_TYPE,
    CHECKPOINTS_CUSTOM_TYPE,
    COMPACTION_SETTINGS_CUSTOM_TYPE, PROCESS_CUSTOM_TYPE, SUBAGENT_EVENT_ACK_CUSTOM_TYPE,
    SUBAGENT_EVENT_CUSTOM_TYPE, SUBAGENT_META_CUSTOM_TYPE, SUBAGENT_NOTIFICATION_CUSTOM_TYPE,
    SUBAGENT_RESULT_CUSTOM_TYPE, SUBAGENT_STATUS_CUSTOM_TYPE, TOOL_SELECTION_CUSTOM_TYPE,
};
pub use index::{ProjectRef, SessionIndex};
pub use projection::build_context;
pub use repair::{
    read_session_repairing_interruptions, repair_interrupted_tool_calls, unresolved_tool_calls,
    INTERRUPTED_TOOL_RESULT_TEXT,
};
pub use repo_ops::{
    active_branch, append_model_change, append_session_info, append_thinking_level_change,
    build_tree, compute_context_usage, compute_stats, create_session_file,
    create_session_file_with_parent, entry_text, last_assistant_entry_id, load_session,
    read_header_only_info, read_session_info, resolve_session_settings, scan_sessions,
    session_dir_for_cwd, session_settings, session_title, slice_active_branch, ContextModel,
    ContextUsage, ModelRef, SessionContext, SessionFile, SessionInfo, SessionRelation,
    SessionSettings, SessionStats, TokenStats, TreeNode, BranchPreview, DEFAULT_CONTEXT_WINDOW,
};
pub use fork::{
    fork_session_file, ForkError, ForkMode, ForkOutcome, ForkParams,
};
pub use store::{V3SessionRepo, V3SessionStorage};

use crate::config::Config;

/// Default number of transcript messages returned by a session snapshot.
pub const DEFAULT_TAIL: usize = 50;
/// Largest `tail` accepted by snapshot/context APIs.
pub const MAX_TAIL: usize = 1000;

/// Filesystem locations used by the session layer.
///
/// `sessions_dir` is `CONFIG.agent_paths.sessions_dir` in production and
/// `cache_dir` is `<data_root>/cache` (the index lives at
/// `<cache_dir>/session-index.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionConfig {
    pub sessions_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl SessionConfig {
    pub fn new(sessions_dir: impl Into<PathBuf>, cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            sessions_dir: sessions_dir.into(),
            cache_dir: cache_dir.into(),
        }
    }

    /// Build from the ActForce process configuration.
    pub(crate) fn from_config(config: &Config) -> Self {
        Self {
            sessions_dir: config.agent_paths.sessions_dir.clone(),
            cache_dir: config.data_root.join("cache"),
        }
    }

    /// Build from the process-wide ActForce configuration (`crate::CONFIG`).
    pub fn from_global() -> Self {
        Self::from_config(&crate::config::CONFIG)
    }

    /// Build a layout under an ActForce data root, honouring
    /// `ACTFORCE_AGENT_DIR` via `quickpi::AgentPaths`.
    pub fn from_data_root(data_root: impl AsRef<Path>) -> Self {
        let data_root = data_root.as_ref();
        let paths = quickpi::AgentPaths::resolve(data_root);
        Self {
            sessions_dir: paths.sessions_dir,
            cache_dir: data_root.join("cache"),
        }
    }

    pub fn session_index_path(&self) -> PathBuf {
        self.cache_dir.join("session-index.json")
    }

    pub fn ui_state_path(&self) -> PathBuf {
        self.cache_dir.join("session-ui-state.json")
    }
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self::from_global()
    }
}

/// Same encoded-cwd naming rule as pi / pi-star: drop one leading separator
/// and replace path separators and `:` with `-`.
///
/// `/home/me/repo` -> `--home-me-repo--`
pub fn encode_cwd(cwd: &Path) -> String {
    let simplified = simplify_path(cwd);
    let text = simplified.to_string_lossy();
    let rest = text
        .strip_prefix(['/', '\\'])
        .unwrap_or(text.as_ref())
        .replace(['/', '\\', ':'], "-");
    format!("--{rest}--")
}

fn simplify_path(path: &Path) -> PathBuf {
    let normalized = lexical_normalize(path);
    #[cfg(windows)]
    {
        let text = normalized.to_string_lossy();
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    normalized
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !path.is_absolute() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        if path.is_absolute() {
            PathBuf::from("/")
        } else {
            PathBuf::from(".")
        }
    } else {
        out
    }
}

/// Find a session file by id in any encoded-cwd folder under `sessions_dir`.
/// Never trusts the id as a path.
pub fn session_file_for_id(sessions_dir: &Path, id: &str) -> Option<PathBuf> {
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
        return None;
    }
    let projects = std::fs::read_dir(sessions_dir).ok()?;
    for project in projects.flatten() {
        if !project.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(project.path()) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if stem == id || stem.ends_with(&format!("_{id}")) {
                    return Some(path);
                }
            }
        }
    }
    None
}

/// Resolve a session id (or an existing `.jsonl` path) to its file.
pub fn resolve_session_path(config: &SessionConfig, id: &str) -> Option<PathBuf> {
    session_file_for_id(&config.sessions_dir, id).or_else(|| {
        let path = PathBuf::from(id);
        if path.is_file() {
            Some(path)
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_cwd_matches_pi_layout() {
        assert_eq!(encode_cwd(Path::new("/home/me/repo")), "--home-me-repo--");
        assert_eq!(
            encode_cwd(Path::new("C:\\Users\\me\\repo")),
            "--C--Users-me-repo--"
        );
    }
}
