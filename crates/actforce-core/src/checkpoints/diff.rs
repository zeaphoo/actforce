//! Unified diff parsing, size limiting and path validation for checkpoint views.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Hard upper bound for a single checkpoint diff response (1 MiB).
pub const MAX_DIFF_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffLineKind {
    Context,
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    #[serde(rename = "type")]
    pub kind: DiffLineKind,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    pub header: String,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFile {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub path: String,
    pub status: String,
    pub binary: bool,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: Vec<DiffHunk>,
}

impl DiffFile {
    fn new(old_path: Option<String>, new_path: Option<String>) -> Self {
        let path = new_path
            .clone()
            .or_else(|| old_path.clone())
            .unwrap_or_default();
        Self {
            old_path,
            new_path,
            path,
            status: "modified".to_string(),
            binary: false,
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
        }
    }

    fn refresh_path(&mut self) {
        if let Some(path) = self.new_path.clone().or_else(|| self.old_path.clone()) {
            self.path = path;
        }
    }
}

#[derive(Debug)]
struct ActiveHunk {
    file_index: usize,
    hunk_index: usize,
    old_line: u32,
    new_line: u32,
    old_remaining: u32,
    new_remaining: u32,
}

fn strip_diff_prefix(raw: &str) -> String {
    let trimmed = raw.trim();
    let unquoted = if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    if let Some(rest) = unquoted.strip_prefix("a/").or_else(|| unquoted.strip_prefix("b/")) {
        rest.to_string()
    } else {
        unquoted.to_string()
    }
}

fn parse_diff_path(raw: &str) -> Option<String> {
    let value = raw.trim_end_matches('\r').trim();
    if value.is_empty() || value == "/dev/null" {
        return None;
    }
    Some(strip_diff_prefix(value))
}

fn parse_rename_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim_end_matches('\r').trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        Some(trimmed[1..trimmed.len() - 1].to_string())
    } else {
        Some(trimmed.to_string())
    }
}

fn parse_git_header_paths(line: &str) -> (Option<String>, Option<String>) {
    let rest = line.strip_prefix("diff --git ").unwrap_or(line).trim();
    if let Some(index) = rest.rfind(" b/") {
        let old = rest[..index].trim();
        let new = &rest[index + 1..];
        return (
            (!old.is_empty()).then(|| strip_diff_prefix(old)),
            (!new.is_empty()).then(|| strip_diff_prefix(new)),
        );
    }
    let mut parts = rest.split_whitespace();
    let old = parts.next().map(strip_diff_prefix);
    let new = parts.next().map(strip_diff_prefix);
    (old, new)
}

fn parse_range(spec: &str) -> Option<(u32, u32)> {
    let mut pieces = spec.split(',');
    let start = pieces.next()?.parse::<u32>().ok()?;
    let count = match pieces.next() {
        Some(value) => value.parse::<u32>().ok()?,
        None => 1,
    };
    if pieces.next().is_some() {
        return None;
    }
    Some((start, count))
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = line.strip_prefix("@@ ")?;
    let end = rest.find(" @@")?;
    let spec = &rest[..end];
    let mut parts = spec.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    if parts.next().is_some() {
        return None;
    }
    let (old_start, old_lines) = parse_range(old)?;
    let (new_start, new_lines) = parse_range(new)?;
    Some((old_start, old_lines, new_start, new_lines))
}

/// Parse a unified/git patch into files, hunks and lines with old/new line numbers.
pub fn parse_unified_diff(text: &str) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut current: Option<usize> = None;
    let mut active: Option<ActiveHunk> = None;
    let mut saw_old_header = false;
    let mut saw_new_header = false;

    let source = text.strip_suffix('\n').unwrap_or(text);
    for raw_line in source.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);

        if line.starts_with("diff --git ") {
            active = None;
            let (old_path, new_path) = parse_git_header_paths(line);
            files.push(DiffFile::new(old_path, new_path));
            current = Some(files.len() - 1);
            saw_old_header = false;
            saw_new_header = false;
            continue;
        }

        if let Some(hunk) = active.as_mut() {
            let consumes = line.starts_with(' ')
                || line.starts_with('+')
                || line.starts_with('-')
                || line.starts_with('\\')
                || line.is_empty();
            if consumes {
                let file = &mut files[hunk.file_index];
                let hunk_lines = &mut file.hunks[hunk.hunk_index].lines;
                match line.chars().next() {
                    Some('\\') => {
                        // "\ No newline at end of file" marker: do not consume counts.
                        continue;
                    }
                    Some('+') => {
                        hunk_lines.push(DiffLine {
                            kind: DiffLineKind::Add,
                            content: line[1..].to_string(),
                            old_line: None,
                            new_line: Some(hunk.new_line),
                        });
                        file.additions += 1;
                        hunk.new_line += 1;
                        hunk.new_remaining = hunk.new_remaining.saturating_sub(1);
                    }
                    Some('-') => {
                        hunk_lines.push(DiffLine {
                            kind: DiffLineKind::Remove,
                            content: line[1..].to_string(),
                            old_line: Some(hunk.old_line),
                            new_line: None,
                        });
                        file.deletions += 1;
                        hunk.old_line += 1;
                        hunk.old_remaining = hunk.old_remaining.saturating_sub(1);
                    }
                    Some(' ') => {
                        hunk_lines.push(DiffLine {
                            kind: DiffLineKind::Context,
                            content: line[1..].to_string(),
                            old_line: Some(hunk.old_line),
                            new_line: Some(hunk.new_line),
                        });
                        hunk.old_line += 1;
                        hunk.new_line += 1;
                        hunk.old_remaining = hunk.old_remaining.saturating_sub(1);
                        hunk.new_remaining = hunk.new_remaining.saturating_sub(1);
                    }
                    None => {
                        // Empty context line emitted without a leading space.
                        if hunk.old_remaining > 0 && hunk.new_remaining > 0 {
                            hunk_lines.push(DiffLine {
                                kind: DiffLineKind::Context,
                                content: String::new(),
                                old_line: Some(hunk.old_line),
                                new_line: Some(hunk.new_line),
                            });
                            hunk.old_line += 1;
                            hunk.new_line += 1;
                            hunk.old_remaining -= 1;
                            hunk.new_remaining -= 1;
                        }
                    }
                    _ => {}
                }
                if hunk.old_remaining == 0 && hunk.new_remaining == 0 {
                    active = None;
                }
                continue;
            }
            if !line.starts_with("@@") {
                active = None;
            }
        }

        if let Some(rest) = line.strip_prefix("--- ") {
            if current.is_none() || saw_old_header {
                files.push(DiffFile::new(None, None));
                current = Some(files.len() - 1);
            }
            let index = current.unwrap();
            let file = &mut files[index];
            file.old_path = parse_diff_path(rest);
            if file.old_path.is_none() {
                file.status = "added".to_string();
            }
            file.refresh_path();
            saw_old_header = true;
            saw_new_header = false;
            continue;
        }
        if let Some(rest) = line.strip_prefix("+++ ") {
            if current.is_none() || saw_new_header {
                files.push(DiffFile::new(None, None));
                current = Some(files.len() - 1);
            }
            let index = current.unwrap();
            let file = &mut files[index];
            file.new_path = parse_diff_path(rest);
            if file.new_path.is_none() {
                file.status = "deleted".to_string();
            } else if file.old_path.is_none() {
                file.status = "added".to_string();
            }
            file.refresh_path();
            saw_new_header = true;
            continue;
        }

        if let Some(index) = current {
            if line.starts_with("new file mode") {
                files[index].status = "added".to_string();
                continue;
            }
            if line.starts_with("deleted file mode") {
                files[index].status = "deleted".to_string();
                continue;
            }
            if let Some(rest) = line.strip_prefix("rename from ") {
                files[index].old_path = parse_rename_path(rest);
                files[index].status = "renamed".to_string();
                files[index].refresh_path();
                continue;
            }
            if let Some(rest) = line.strip_prefix("rename to ") {
                files[index].new_path = parse_rename_path(rest);
                files[index].status = "renamed".to_string();
                files[index].refresh_path();
                continue;
            }
            if line.starts_with("Binary files ") || line == "GIT binary patch" {
                files[index].binary = true;
                continue;
            }
        }

        if line.starts_with("@@") {
            let Some((old_start, old_lines, new_start, new_lines)) = parse_hunk_header(line) else {
                continue;
            };
            let Some(index) = current else { continue };
            let file = &mut files[index];
            let hunk_index = file.hunks.len();
            file.hunks.push(DiffHunk {
                header: line.to_string(),
                old_start,
                old_lines,
                new_start,
                new_lines,
                lines: Vec::new(),
            });
            active = Some(ActiveHunk {
                file_index: index,
                hunk_index,
                old_line: old_start,
                new_line: new_start,
                old_remaining: old_lines,
                new_remaining: new_lines,
            });
        }
    }

    files
        .into_iter()
        .filter(|file| {
            !file.path.is_empty()
                || !file.hunks.is_empty()
                || file.binary
                || file.status != "modified"
        })
        .collect()
}

/// Validate a user supplied diff path and normalize it to a repository-relative
/// slash path. Rejects absolute paths outside `cwd` and any `..` traversal.
pub fn validate_diff_path(cwd: &Path, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("path is required".to_string());
    }
    if trimmed.chars().any(|ch| ch == '\0' || ch == '\n' || ch == '\r') {
        return Err("path contains invalid characters".to_string());
    }

    let cwd_norm = crate::projects::lexical_normalize(cwd);
    let relative: PathBuf = if Path::new(trimmed).is_absolute() {
        let normalized = crate::projects::lexical_normalize(Path::new(trimmed));
        let Ok(stripped) = normalized.strip_prefix(&cwd_norm) else {
            return Err("path is outside the session working directory".to_string());
        };
        if stripped.as_os_str().is_empty() {
            return Err("path must name a file".to_string());
        }
        stripped.to_path_buf()
    } else {
        let unix = trimmed.replace('\\', "/");
        let mut out = PathBuf::new();
        for part in unix.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                return Err("path must not contain parent traversal".to_string());
            }
            out.push(part);
        }
        if out.as_os_str().is_empty() {
            return Err("path must name a file".to_string());
        }
        out
    };

    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if text.is_empty() || text == ".." {
                    return Err("path must not contain parent traversal".to_string());
                }
                parts.push(text.into_owned());
            }
            Component::CurDir => {}
            _ => return Err("path must be relative to the session working directory".to_string()),
        }
    }
    if parts.is_empty() {
        return Err("path must name a file".to_string());
    }
    Ok(parts.join("/"))
}

/// Cap a diff string to at most `max_bytes` without splitting a UTF-8 character.
pub fn cap_diff_text(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }
    let mut cut = max_bytes;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    if let Some(newline) = text[..cut].rfind('\n') {
        if newline > 0 {
            cut = newline + 1;
        }
    }
    (text[..cut].to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"diff --git a/b.txt b/b.txt
new file mode 100644
index 0000000000..e4034c2df9 100644
--- /dev/null
+++ b/b.txt
@@ -0,0 +1 @@
+new

diff --git a/a.txt b/c.txt
similarity index 57%
rename from a.txt
rename to c.txt
index 051fab83b1..ccc452a3d1 100644
--- a/a.txt
+++ b/c.txt
@@ -1,3 +1,4 @@
 one
-two
+TWO
 three
+four

diff --git a/d.txt b/d.txt
deleted file mode 100644
--- a/d.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
"#;

    #[test]
    fn parses_added_renamed_modified_and_deleted_files() {
        let files = parse_unified_diff(SAMPLE);
        assert_eq!(files.len(), 3);

        let added = &files[0];
        assert_eq!(added.status, "added");
        assert_eq!(added.path, "b.txt");
        assert_eq!(added.old_path, None);
        assert_eq!(added.additions, 1);
        assert_eq!(added.deletions, 0);
        assert_eq!(added.hunks[0].lines[0].kind, DiffLineKind::Add);
        assert_eq!(added.hunks[0].lines[0].new_line, Some(1));

        let renamed = &files[1];
        assert_eq!(renamed.status, "renamed");
        assert_eq!(renamed.old_path.as_deref(), Some("a.txt"));
        assert_eq!(renamed.new_path.as_deref(), Some("c.txt"));
        assert_eq!(renamed.path, "c.txt");
        assert_eq!(renamed.additions, 2);
        assert_eq!(renamed.deletions, 1);
        let hunk = &renamed.hunks[0];
        assert_eq!((hunk.old_start, hunk.old_lines), (1, 3));
        assert_eq!((hunk.new_start, hunk.new_lines), (1, 4));
        assert_eq!(hunk.lines[1].content, "two");
        assert_eq!(hunk.lines[1].kind, DiffLineKind::Remove);
        assert_eq!(hunk.lines[1].old_line, Some(2));
        assert_eq!(hunk.lines[2].content, "TWO");
        assert_eq!(hunk.lines[2].new_line, Some(2));
        assert_eq!(hunk.lines[3].old_line, Some(3));
        assert_eq!(hunk.lines[3].new_line, Some(3));

        let deleted = &files[2];
        assert_eq!(deleted.status, "deleted");
        assert_eq!(deleted.path, "d.txt");
        assert_eq!(deleted.old_path.as_deref(), Some("d.txt"));
        assert_eq!(deleted.new_path, None);
        assert_eq!(deleted.deletions, 1);
    }

    #[test]
    fn parses_plain_unified_diff_and_binary_marker() {
        let plain = "--- a/one.txt\n+++ b/one.txt\n@@ -1 +1 @@\n-old\n+new\n";
        let files = parse_unified_diff(plain);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].old_path.as_deref(), Some("one.txt"));
        assert_eq!(files[0].new_path.as_deref(), Some("one.txt"));
        assert_eq!(files[0].hunks[0].lines.len(), 2);

        let binary = "diff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n";
        let files = parse_unified_diff(binary);
        assert_eq!(files.len(), 1);
        assert!(files[0].binary);
        assert_eq!(files[0].path, "img.png");
    }

    #[test]
    fn truncated_hunk_does_not_panic_and_keeps_completed_lines() {
        let text = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n";
        let files = parse_unified_diff(text);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].hunks[0].lines.len(), 2);
        assert_eq!(files[0].deletions, 1);
    }

    #[test]
    fn validates_relative_and_absolute_paths_under_cwd() {
        let cwd = Path::new("/work/repo");
        assert_eq!(validate_diff_path(cwd, "src/a.ts").unwrap(), "src/a.ts");
        assert_eq!(validate_diff_path(cwd, "/work/repo/src/a.ts").unwrap(), "src/a.ts");
        assert_eq!(validate_diff_path(cwd, "./a.txt").unwrap(), "a.txt");
        assert!(validate_diff_path(cwd, "../secret.txt").is_err());
        assert!(validate_diff_path(cwd, "src/../../secret.txt").is_err());
        assert!(validate_diff_path(cwd, "/etc/passwd").is_err());
        assert!(validate_diff_path(cwd, "/work/repo/../secret.txt").is_err());
        assert!(validate_diff_path(cwd, "..\\secret.txt").is_err());
        assert!(validate_diff_path(cwd, "").is_err());
    }

    #[test]
    fn caps_diff_output_at_char_boundary_and_prefers_newline() {
        let text = "line one\nline two\nline three\n";
        let (capped, truncated) = cap_diff_text(text, 12);
        assert!(truncated);
        assert_eq!(capped, "line one\n");
        let (same, truncated) = cap_diff_text("short\n", 64);
        assert!(!truncated);
        assert_eq!(same, "short\n");

        let multibyte = "你好世界\n";
        let (capped, truncated) = cap_diff_text(multibyte, 7);
        assert!(truncated);
        assert!(capped.is_char_boundary(capped.len()));
        assert!(capped.len() <= 7);
    }
}
