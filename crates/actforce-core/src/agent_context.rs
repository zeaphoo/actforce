//! Session context assembly for QuickPI: project instruction files, global
//! instructions, extra host instructions, and enabled skills.
//!
//! Context-file discovery follows pi-star's `resource-loader.ts` rules:
//! - the global instruction file is loaded first;
//! - ancestors are walked from `cwd` to the filesystem root and emitted
//!   root-first / `cwd`-last, so deeper instructions win by appearing later;
//! - in each directory the first matching candidate wins, with
//!   `AGENTS.override.md` > `AGENTS.md` > `AGENTS.MD` > `CLAUDE.md` >
//!   `CLAUDE.MD`;
//! - duplicate canonical paths are loaded only once.
//!
//! To keep a huge file from blowing up the prompt, each file and the total set
//! are capped by character budgets. Truncated files carry a short notice and
//! are marked `truncated` in the `/system-prompt` response.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use quickpi_harness::types::Skill;
use serde_json::{json, Value};
use sqlx::Row;

use crate::database::DbPool;

/// Candidate context filenames in priority order (first existing file wins per
/// directory). Mirrors quickpi-harness / pi's context-file loader.
pub const CONTEXT_FILE_CANDIDATES: &[&str] = &[
    "AGENTS.override.md",
    "AGENTS.md",
    "AGENTS.MD",
    "CLAUDE.md",
    "CLAUDE.MD",
];

/// Per-file character budget for injected context files.
pub const MAX_CONTEXT_FILE_CHARS: usize = 16_000;
/// Total character budget across all injected context files.
pub const MAX_CONTEXT_TOTAL_CHARS: usize = 48_000;
/// Skill descriptions are part of the always-on system prompt listing.
const MAX_SKILL_DESCRIPTION_CHARS: usize = 1024;
const TRUNCATION_NOTICE: &str = "\n\n[... truncated to fit the context budget ...]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextFile {
    /// Absolute path of the discovered file.
    pub path: PathBuf,
    /// Injected content (already trimmed and possibly truncated).
    pub content: String,
    /// Whether `content` was truncated by the per-file or total budget.
    pub truncated: bool,
}

impl ContextFile {
    pub fn bytes(&self) -> usize {
        self.content.len()
    }

    pub fn chars(&self) -> usize {
        self.content.chars().count()
    }

    pub fn path_string(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

/// Discover context files using the production budgets.
pub fn collect_context_files(cwd: &Path, global_instructions: &Path) -> Vec<ContextFile> {
    collect_context_files_with_limits(
        cwd,
        global_instructions,
        MAX_CONTEXT_FILE_CHARS,
        MAX_CONTEXT_TOTAL_CHARS,
    )
}

/// Discover context files with explicit budgets (used by tests).
pub fn collect_context_files_with_limits(
    cwd: &Path,
    global_instructions: &Path,
    max_file_chars: usize,
    max_total_chars: usize,
) -> Vec<ContextFile> {
    if max_total_chars == 0 {
        return Vec::new();
    }

    // Build the candidate list in injection order: global first, then ancestor
    // files root-first so the closest directory to `cwd` is injected last.
    let mut candidates: Vec<PathBuf> = Vec::new();
    if global_instructions.as_os_str().len() > 0 {
        candidates.push(global_instructions.to_path_buf());
    }

    let mut ancestors: Vec<PathBuf> = Vec::new();
    let mut current = cwd.to_path_buf();
    loop {
        if let Some(path) = first_context_candidate(&current) {
            ancestors.push(path);
        }
        let parent = match current.parent() {
            Some(parent) if parent != current => parent.to_path_buf(),
            _ => break,
        };
        current = parent;
    }
    ancestors.reverse();
    candidates.extend(ancestors);

    let mut files = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut used_chars: usize = 0;

    for path in candidates {
        let key = canonical_key(&path);
        if !seen.insert(key) {
            continue;
        }
        let remaining = max_total_chars.saturating_sub(used_chars);
        if remaining == 0 {
            break;
        }
        let limit = remaining.min(max_file_chars);
        if let Some(file) = load_context_file(&path, limit) {
            used_chars += file.chars();
            files.push(file);
        }
    }

    files
}

fn first_context_candidate(dir: &Path) -> Option<PathBuf> {
    for name in CONTEXT_FILE_CANDIDATES {
        let candidate = dir.join(name);
        if std::fs::metadata(&candidate)
            .map(|meta| meta.is_file())
            .unwrap_or(false)
        {
            return Some(candidate);
        }
    }
    None
}

fn load_context_file(path: &Path, max_chars: usize) -> Option<ContextFile> {
    if max_chars == 0 {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (content, truncated) = truncate_chars(trimmed, max_chars);
    let absolute = std::fs::canonicalize(path).unwrap_or_else(|_| absolutize_lexical(path));
    Some(ContextFile {
        path: absolute,
        content,
        truncated,
    })
}

fn truncate_chars(text: &str, limit: usize) -> (String, bool) {
    if limit == 0 {
        return (String::new(), !text.is_empty());
    }
    let total = text.chars().count();
    if total <= limit {
        return (text.to_string(), false);
    }
    let notice_chars = TRUNCATION_NOTICE.chars().count();
    if limit <= notice_chars {
        return (text.chars().take(limit).collect(), true);
    }
    let keep = limit - notice_chars;
    let mut out: String = text.chars().take(keep).collect();
    out.push_str(TRUNCATION_NOTICE);
    (out, true)
}

fn canonical_key(path: &Path) -> String {
    let normalized = std::fs::canonicalize(path).unwrap_or_else(|_| absolutize_lexical(path));
    normalized.to_string_lossy().replace('\\', "/")
}

fn absolutize_lexical(path: &Path) -> PathBuf {
    let base = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    };
    let joined = base.join(path);
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Serialize discovered files for the `/api/agent/{id}/system-prompt` payload.
pub fn context_file_summaries(files: &[ContextFile]) -> Vec<Value> {
    files
        .iter()
        .map(|file| {
            json!({
                "path": file.path_string(),
                "bytes": file.bytes(),
                "chars": file.chars(),
                "truncated": file.truncated,
            })
        })
        .collect()
}

/// Host-level extra instructions appended after skills/context files.
pub fn extra_system_prompt() -> Option<String> {
    std::env::var("ACTFORCE_AGENT_SYSTEM_PROMPT")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[derive(Debug, Clone)]
struct SkillRecord {
    id: String,
    name: String,
    description: Option<String>,
    content: Option<String>,
}

/// Load enabled built-in skills (merging persisted enable/disable state) plus
/// enabled user skills from the main database, mapped to QuickPI's `Skill`
/// structure for progressive system-prompt injection.
///
/// Disabled skills are never returned. Skill bodies are materialized under
/// `<agent_dir>/skills/actforce/<id>/SKILL.md` so the location advertised in
/// the system prompt is a real, readable file; the full body also rides on the
/// `Skill.content` field for QuickPI's invocation path.
pub async fn load_enabled_skills(db_pool: &DbPool, agent_dir: &Path) -> Vec<Skill> {
    let mut records: Vec<SkillRecord> = Vec::new();

    let builtin_base = crate::builtin_skills::get_builtin_skills();
    match crate::builtin_skills::merge_builtin_skill_settings(db_pool, builtin_base.clone()).await {
        Ok(builtins) => {
            for skill in builtins.into_iter().filter(|skill| skill.is_enabled) {
                records.push(SkillRecord {
                    id: skill.id.unwrap_or_else(|| skill.name.clone()),
                    name: skill.name,
                    description: skill.description,
                    content: skill.content,
                });
            }
        }
        Err(error) => {
            tracing::debug!(%error, "failed to merge builtin skill enable state; using embedded defaults");
            for skill in builtin_base.into_iter().filter(|skill| skill.is_enabled) {
                records.push(SkillRecord {
                    id: skill.id.unwrap_or_else(|| skill.name.clone()),
                    name: skill.name,
                    description: skill.description,
                    content: skill.content,
                });
            }
        }
    }

    match sqlx::query(
        "SELECT id, name, description, content FROM skills WHERE is_enabled != 0 ORDER BY name",
    )
    .fetch_all(db_pool)
    .await
    {
        Ok(rows) => {
            for row in rows {
                records.push(SkillRecord {
                    id: row.try_get::<String, _>("id").unwrap_or_default(),
                    name: row.try_get::<String, _>("name").unwrap_or_default(),
                    description: row.try_get::<Option<String>, _>("description").ok().flatten(),
                    content: row.try_get::<Option<String>, _>("content").ok().flatten(),
                });
            }
        }
        Err(error) => {
            tracing::debug!(%error, "failed to load user skills for system prompt");
        }
    }

    let mut seen_names: HashSet<String> = HashSet::new();
    let mut skills = Vec::new();
    for record in records {
        let name = record.name.trim().to_string();
        if name.is_empty() || !seen_names.insert(name.clone()) {
            continue;
        }
        let description = truncate_chars(
            record.description.as_deref().unwrap_or_default().trim(),
            MAX_SKILL_DESCRIPTION_CHARS,
        )
        .0;
        let content = record.content.unwrap_or_default();
        let file_path = materialize_skill_file(agent_dir, &record.id, &name, &content);
        skills.push(Skill {
            name,
            description,
            content,
            file_path,
            disable_model_invocation: None,
        });
    }
    skills
}

fn materialize_skill_file(agent_dir: &Path, id: &str, name: &str, content: &str) -> String {
    let dir = agent_dir
        .join("skills")
        .join("actforce")
        .join(sanitize_component(if id.trim().is_empty() { name } else { id }));
    let path = dir.join("SKILL.md");
    let body = if content.trim().is_empty() {
        format!("# {name}\n")
    } else {
        content.to_string()
    };
    let needs_write = std::fs::read_to_string(&path)
        .map(|existing| existing != body)
        .unwrap_or(true);
    if needs_write {
        if let Err(error) = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&path, body))
        {
            tracing::debug!(%error, path = %path.display(), "failed to materialize skill file");
            return format!("actforce://skills/{}", sanitize_component(id));
        }
    }
    let absolute = std::fs::canonicalize(&path).unwrap_or_else(|_| absolutize_lexical(&path));
    absolute.to_string_lossy().into_owned()
}

fn sanitize_component(value: &str) -> String {
    let cleaned: String = value
        .trim()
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
        "skill".to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn discovers_global_then_shallow_to_deep_with_per_dir_priority() {
        let temp = tempfile::tempdir().unwrap();
        let global = temp.path().join("global").join("AGENTS.md");
        let project = temp.path().join("project");
        let middle = project.join("a");
        let deep = middle.join("b");
        std::fs::create_dir_all(&deep).unwrap();

        write(&global, "GLOBAL");
        write(&project.join("AGENTS.override.md"), "ROOT_OVERRIDE");
        write(&project.join("AGENTS.md"), "ROOT_PLAIN");
        write(&middle.join("AGENTS.md"), "MIDDLE_AGENTS");
        write(&middle.join("CLAUDE.md"), "MIDDLE_CLAUDE");
        write(&deep.join("CLAUDE.md"), "DEEP_CLAUDE");

        let files = collect_context_files(&deep, &global);
        let contents: Vec<&str> = files.iter().map(|f| f.content.as_str()).collect();
        assert_eq!(
            contents,
            vec!["GLOBAL", "ROOT_OVERRIDE", "MIDDLE_AGENTS", "DEEP_CLAUDE"]
        );
        assert!(files.iter().all(|file| !file.truncated));
    }

    #[test]
    fn override_wins_and_duplicate_paths_are_deduped() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        write(&project.join("AGENTS.md"), "PLAIN");
        let override_path = project.join("AGENTS.override.md");
        write(&override_path, "OVERRIDE");

        // Global points at the same override file as the cwd ancestor; the
        // canonical path must appear exactly once.
        let files = collect_context_files(&project, &override_path);
        assert_eq!(files.len(), 1, "{files:?}");
        assert_eq!(files[0].content, "OVERRIDE");
        assert!(files[0].path.ends_with("AGENTS.override.md"));
    }

    #[test]
    fn missing_files_directories_and_empty_files_are_tolerated() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join("AGENTS.md")).unwrap();
        write(&project.join("AGENTS.md").join("ignored.txt"), "nested");
        let missing_global = temp.path().join("missing").join("AGENTS.md");

        // Directory named AGENTS.md is skipped; CLAUDE.md is picked instead.
        let files = collect_context_files(&project, &missing_global);
        assert!(files.is_empty());

        write(&project.join("CLAUDE.md"), "  \n ");
        assert!(collect_context_files(&project, &missing_global).is_empty());

        write(&project.join("CLAUDE.md"), "CLAUDE_FALLBACK");
        let files = collect_context_files(&project, &missing_global);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].content, "CLAUDE_FALLBACK");
        assert!(files[0].path.ends_with("CLAUDE.md"));
    }

    #[test]
    fn truncates_per_file_and_total_budgets() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let middle = root.join("a");
        let deep = middle.join("b");
        let missing_global = temp.path().join("missing").join("AGENTS.md");
        let long = "x".repeat(400);
        write(&root.join("AGENTS.md"), &long);
        write(&middle.join("AGENTS.md"), &long);
        write(&deep.join("AGENTS.md"), &long);

        let notice_chars = TRUNCATION_NOTICE.chars().count();
        let per_file = notice_chars + 40;
        let total = per_file + notice_chars + 10;
        let files = collect_context_files_with_limits(
            &deep,
            &missing_global,
            per_file,
            total,
        );
        // Deepest file is last in order and is dropped once the total budget
        // is exhausted; the earlier two are truncated in place.
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(files[0].truncated);
        assert!(files[1].truncated);
        assert_eq!(files[0].chars(), per_file);
        assert_eq!(files[1].chars(), notice_chars + 10);
        assert!(files[0].content.ends_with(TRUNCATION_NOTICE));
        assert!(files[1].content.ends_with(TRUNCATION_NOTICE));
        let used: usize = files.iter().map(ContextFile::chars).sum();
        assert_eq!(used, total);
        assert!(files.iter().all(|file| file.chars() <= per_file));
        let summaries = context_file_summaries(&files);
        assert_eq!(summaries[0]["chars"], per_file as u64);
        assert_eq!(summaries[0]["bytes"], files[0].bytes() as u64);
        assert_eq!(summaries[0]["truncated"], true);
    }
}
