//! On-disk layout for the QuickPI engine inside ActForce.
//!
//! QuickPI (like pi-star) takes every path from its host. ActForce therefore
//! owns the layout and keeps it **inside its own data root** — never in pi's
//! `~/.pi/agent`, so the two products cannot see or corrupt each other's
//! sessions, skills or settings.
//!
//! ```text
//! $ACTFORCE_DATA_ROOT/agent/            <- agent_dir ($ACTFORCE_AGENT_DIR)
//!   sessions/<conversation>.jsonl       <- engine session state
//!   skills/                             <- SKILL.md catalog
//!   AGENTS.md                           <- optional global context file
//!   workspace/<conversation>/           <- tool cwd / allowed root
//! ```

use std::path::{Component, Path, PathBuf};

use tracing::{error, warn};

/// Overrides the agent dir. Defaults to `<data_root>/agent`.
pub const AGENT_DIR_ENV: &str = "ACTFORCE_AGENT_DIR";
/// pi's own override, which ActForce must never honour.
const PI_AGENT_DIR_ENV: &str = "PI_CODING_AGENT_DIR";

#[derive(Debug, Clone)]
pub struct AgentPaths {
    /// Root of all QuickPI state.
    pub agent_dir: PathBuf,
    /// `<agent_dir>/sessions`
    pub sessions_dir: PathBuf,
    /// `<agent_dir>/workspace` (one sub-directory per conversation).
    pub workspace_dir: PathBuf,
    /// `<agent_dir>/skills`
    pub skills_dir: PathBuf,
    /// `<agent_dir>/AGENTS.md`
    pub global_instructions: PathBuf,
}

impl AgentPaths {
    /// Resolve the layout under an ActForce data root.
    ///
    /// `ACTFORCE_AGENT_DIR` wins when set, but a value that points at pi's own
    /// agent directory is rejected: isolation is a hard invariant, so we log and
    /// fall back to the default instead of silently sharing state with pi.
    pub fn resolve(data_root: &Path) -> Self {
        let default = normalize_lexical(&data_root.join("agent"));
        let requested = std::env::var_os(AGENT_DIR_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .map(|path| {
                if path.is_absolute() {
                    normalize_lexical(&path)
                } else {
                    normalize_lexical(&data_root.join(path))
                }
            });

        let agent_dir = match requested {
            Some(path) if overlaps_pi_agent_dir(&path) => {
                error!(
                    target: "quickpi",
                    requested = %path.display(),
                    "ACTFORCE_AGENT_DIR points at pi's agent directory; falling back to the ActForce data root"
                );
                default
            }
            Some(path) => path,
            None => default,
        };

        Self::from_agent_dir(agent_dir)
    }

    pub fn from_agent_dir(agent_dir: impl Into<PathBuf>) -> Self {
        let agent_dir = normalize_lexical(&agent_dir.into());
        Self {
            sessions_dir: agent_dir.join("sessions"),
            workspace_dir: agent_dir.join("workspace"),
            skills_dir: agent_dir.join("skills"),
            global_instructions: agent_dir.join("AGENTS.md"),
            agent_dir,
        }
    }

    /// Fail when this layout would collide with pi's agent directory.
    pub fn guard(&self) -> anyhow::Result<()> {
        if overlaps_pi_agent_dir(&self.agent_dir) {
            anyhow::bail!(
                "QuickPI agent dir {} overlaps pi's agent dir; refusing to share state",
                self.agent_dir.display()
            );
        }
        Ok(())
    }

    /// Per-conversation tool working directory.
    pub fn conversation_workspace(&self, conversation_id: &str) -> PathBuf {
        self.workspace_dir.join(sanitize_component(conversation_id))
    }

    /// Create the directories the engine needs.
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.agent_dir)?;
        std::fs::create_dir_all(&self.sessions_dir)?;
        std::fs::create_dir_all(&self.workspace_dir)?;
        std::fs::create_dir_all(&self.skills_dir)?;
        Ok(())
    }
}

/// Lexical normalization: collapse `.`/`..` without touching the filesystem
/// (the target may not exist yet).
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Every directory pi may treat as its agent dir.
fn pi_agent_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(value) = std::env::var_os(PI_AGENT_DIR_ENV) {
        if !value.is_empty() {
            dirs.push(normalize_lexical(Path::new(&value)));
        }
    }
    if let Some(home) = home_dir() {
        dirs.push(normalize_lexical(&home.join(".pi").join("agent")));
    }
    dirs
}

fn overlaps_pi_agent_dir(candidate: &Path) -> bool {
    let candidate = normalize_lexical(candidate);
    pi_agent_dirs()
        .into_iter()
        .any(|pi| candidate == pi || candidate.starts_with(&pi) || pi.starts_with(&candidate))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
}

/// Keep conversation ids usable as a single, non-escaping path component.
fn sanitize_component(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_').to_string();
    if trimmed.is_empty() {
        warn!(target: "quickpi", value, "empty conversation id after sanitizing");
        "default".to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_lives_under_the_data_root() {
        let paths = AgentPaths::resolve(Path::new("/tmp/actforce-data"));
        assert_eq!(paths.agent_dir, PathBuf::from("/tmp/actforce-data/agent"));
        assert_eq!(paths.sessions_dir, PathBuf::from("/tmp/actforce-data/agent/sessions"));
        assert_eq!(paths.skills_dir, PathBuf::from("/tmp/actforce-data/agent/skills"));
        assert!(paths.conversation_workspace("conv_1").ends_with("conv_1"));
    }

    #[test]
    fn pi_agent_dirs_are_detected() {
        let home = home_dir().unwrap_or_else(|| PathBuf::from("/home/nobody"));
        let pi = home.join(".pi").join("agent");
        assert!(overlaps_pi_agent_dir(&pi));
        assert!(overlaps_pi_agent_dir(&pi.join("sessions")));
        assert!(!overlaps_pi_agent_dir(&home.join("actforce").join("agent")));
    }

    #[test]
    fn conversation_ids_cannot_escape_the_workspace_root() {
        let paths = AgentPaths::from_agent_dir("/data/agent");
        let workspace = paths.conversation_workspace("../../etc");
        assert!(workspace.starts_with(paths.workspace_dir.clone()));
        assert!(!workspace.to_string_lossy().contains(".."));
    }
}
