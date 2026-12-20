//! Parse fodelta's `diff --name-status -z` into checkpoint file changes.

use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::fodelta::FodeltaOutput;
use super::store::CheckpointStore;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointFileChange {
    pub file_path: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
}

pub fn changes(
    store: &CheckpointStore,
    base: &str,
    target: Option<&str>,
) -> Result<Vec<CheckpointFileChange>> {
    let output = store.diff_name_status(base, target)?;
    output.ensure_success("diff --name-status")?;
    Ok(parse(store.cwd(), &output))
}

pub fn parse(cwd: &Path, output: &FodeltaOutput) -> Vec<CheckpointFileChange> {
    let mut tokens: Vec<&[u8]> = output.stdout.split(|byte| *byte == 0).collect();
    if output.truncated && tokens.last().is_some_and(|token| !token.is_empty()) {
        tokens.pop();
    }
    while tokens.last().is_some_and(|token| token.is_empty()) {
        tokens.pop();
    }
    let mut files = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let code = String::from_utf8_lossy(tokens[index]).into_owned();
        index += 1;
        if code.starts_with('R') || code.starts_with('C') {
            if index + 1 >= tokens.len() {
                break;
            }
            let old = tokens[index];
            let new = tokens[index + 1];
            index += 2;
            files.push(file(cwd, new, Some(old), 'R'));
            continue;
        }
        let Some(path) = tokens.get(index) else { break };
        index += 1;
        let Some(letter) = code.chars().next() else { continue };
        files.push(file(cwd, path, None, letter));
    }
    files.sort_by(|left, right| left.file_path.cmp(&right.file_path));
    files
}

fn status_path(cwd: &Path, relative: &str) -> String {
    let text = cwd.join(relative).to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        text.replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        text
    }
}

fn file(cwd: &Path, path: &[u8], old: Option<&[u8]>, letter: char) -> CheckpointFileChange {
    let path = String::from_utf8_lossy(path).into_owned();
    let file_path = status_path(cwd, &path);
    let original_path = old.map(|old| status_path(cwd, &String::from_utf8_lossy(old)));
    let status = match letter {
        'A' => "added",
        'D' => "deleted",
        'R' => "renamed",
        _ => "modified",
    };
    CheckpointFileChange {
        file_path,
        status: status.to_string(),
        original_path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    fn output(stdout: &[u8], truncated: bool) -> FodeltaOutput {
        FodeltaOutput {
            status: std::process::ExitStatus::from_raw(0),
            stdout: stdout.to_vec(),
            stderr: String::new(),
            truncated,
        }
    }

    #[test]
    fn parses_add_modify_delete_rename() {
        let files = parse(
            Path::new("/repo"),
            &output(b"A\0a.txt\0M\0b.txt\0D\0c.txt\0R66\0old.txt\0new.txt\0", false),
        );
        assert_eq!(files.len(), 4);
        assert_eq!(files[0].status, "added");
        let renamed = files.iter().find(|file| file.status == "renamed").unwrap();
        assert_eq!(renamed.original_path.as_deref(), Some("/repo/old.txt"));
        assert_eq!(renamed.file_path, "/repo/new.txt");
    }

    #[test]
    fn drops_truncated_tail() {
        let files = parse(Path::new("/repo"), &output(b"M\0a.txt\0M\0b.tx", true));
        assert_eq!(files.len(), 1);
    }
}
