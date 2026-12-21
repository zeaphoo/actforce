//! Durable per-session UI state (pinned / archived / unread).
//!
//! State lives in a single small JSON document next to the session index cache
//! (`<cache_dir>/session-ui-state.json`) and is written atomically via a temp
//! file + rename. Invalid ids and unknown fields are ignored so older/newer
//! clients cannot corrupt the document.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::sessions::SessionConfig;

const STATE_VERSION: u32 = 1;
const MAX_SESSION_ID_LEN: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionUiStateView {
    pub revision: u64,
    pub pinned_session_ids: Vec<String>,
    pub archived_session_ids: Vec<String>,
    pub unread_session_ids: Vec<String>,
}

impl Default for SessionUiStateView {
    fn default() -> Self {
        Self {
            revision: 0,
            pinned_session_ids: Vec::new(),
            archived_session_ids: Vec::new(),
            unread_session_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct PersistedSessionUiState {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    pinned_session_ids: Vec<String>,
    #[serde(default)]
    archived_session_ids: Vec<String>,
    #[serde(default)]
    unread_session_ids: Vec<String>,
}

impl Default for PersistedSessionUiState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            revision: 0,
            pinned_session_ids: Vec::new(),
            archived_session_ids: Vec::new(),
            unread_session_ids: Vec::new(),
        }
    }
}

impl PersistedSessionUiState {
    fn normalized(mut self) -> Self {
        self.version = STATE_VERSION;
        self.pinned_session_ids = normalize_ids(std::mem::take(&mut self.pinned_session_ids));
        self.archived_session_ids = normalize_ids(std::mem::take(&mut self.archived_session_ids));
        self.unread_session_ids = normalize_ids(std::mem::take(&mut self.unread_session_ids));
        self
    }

    fn view(&self) -> SessionUiStateView {
        SessionUiStateView {
            revision: self.revision,
            pinned_session_ids: self.pinned_session_ids.clone(),
            archived_session_ids: self.archived_session_ids.clone(),
            unread_session_ids: self.unread_session_ids.clone(),
        }
    }
}

fn default_version() -> u32 {
    STATE_VERSION
}

fn valid_session_id(raw: &str) -> Option<String> {
    let id = raw.trim();
    if id.is_empty()
        || id.len() > MAX_SESSION_ID_LEN
        || id == "."
        || id == ".."
        || id.contains('/')
        || id.contains('\\')
        || id.chars().any(|ch| ch == '\0' || ch.is_control())
    {
        return None;
    }
    Some(id.to_string())
}

fn normalize_ids(values: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for value in values {
        let Some(id) = valid_session_id(&value) else {
            continue;
        };
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

#[derive(Debug, Clone, Default)]
struct UiStateOp {
    id: String,
    pinned: Option<bool>,
    archived: Option<bool>,
    unread: Option<bool>,
}

fn parse_flag(object: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    object.get(key).and_then(Value::as_bool)
}

fn parse_op(value: &Value, default_archived: Option<bool>) -> Option<UiStateOp> {
    match value {
        Value::String(raw) => {
            let id = valid_session_id(raw)?;
            Some(UiStateOp {
                id,
                pinned: None,
                archived: default_archived,
                unread: None,
            })
        }
        Value::Object(object) => {
            let raw_id = object.get("id").and_then(Value::as_str)?;
            let id = valid_session_id(raw_id)?;
            Some(UiStateOp {
                id,
                pinned: parse_flag(object, "pinned"),
                archived: parse_flag(object, "archived").or(default_archived),
                unread: parse_flag(object, "unread"),
            })
        }
        _ => None,
    }
}

fn parse_update(value: &Value) -> Result<Vec<UiStateOp>, String> {
    let Some(object) = value.as_object() else {
        return Err("body must be a JSON object".to_string());
    };
    let mut ops = Vec::new();
    if let Some(set) = object.get("set") {
        if let Some(entries) = set.as_array() {
            for entry in entries {
                if let Some(op) = parse_op(entry, None) {
                    ops.push(op);
                }
            }
        }
    }
    if let Some(restore) = object.get("restore") {
        match restore {
            Value::Array(entries) => {
                for entry in entries {
                    if let Some(op) = parse_op(entry, Some(false)) {
                        ops.push(op);
                    }
                }
            }
            Value::Object(restore_object) => {
                if let Some(ids) = restore_object.get("ids").and_then(Value::as_array) {
                    let pinned = parse_flag(restore_object, "pinned");
                    let unread = parse_flag(restore_object, "unread");
                    for entry in ids {
                        let Some(mut op) = parse_op(entry, Some(false)) else {
                            continue;
                        };
                        if op.pinned.is_none() {
                            op.pinned = pinned;
                        }
                        if op.unread.is_none() {
                            op.unread = unread;
                        }
                        ops.push(op);
                    }
                } else if let Some(op) = parse_op(&Value::Object(restore_object.clone()), Some(false)) {
                    ops.push(op);
                }
            }
            _ => {}
        }
    }
    Ok(ops)
}

fn set_flag(list: &mut Vec<String>, id: &str, enabled: Option<bool>) -> bool {
    let Some(enabled) = enabled else {
        return false;
    };
    if enabled {
        if list.iter().any(|existing| existing == id) {
            return false;
        }
        list.push(id.to_string());
        true
    } else {
        let before = list.len();
        list.retain(|existing| existing != id);
        list.len() != before
    }
}

fn apply_ops(state: &mut PersistedSessionUiState, ops: &[UiStateOp]) -> bool {
    let mut changed = false;
    for op in ops {
        changed |= set_flag(&mut state.pinned_session_ids, &op.id, op.pinned);
        changed |= set_flag(&mut state.archived_session_ids, &op.id, op.archived);
        changed |= set_flag(&mut state.unread_session_ids, &op.id, op.unread);
    }
    changed
}

pub struct SessionUiStateStore {
    path: PathBuf,
    state: Mutex<PersistedSessionUiState>,
}

impl SessionUiStateStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let state = load_state(&path);
        Self {
            path,
            state: Mutex::new(state),
        }
    }

    pub fn from_config(config: &SessionConfig) -> Self {
        Self::new(config.ui_state_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn revision(&self) -> u64 {
        self.state.lock().revision
    }

    pub fn view(&self) -> SessionUiStateView {
        self.state.lock().view()
    }

    /// Apply a `{set:[...], restore:[...]}` payload. Invalid entries are
    /// ignored; only a top-level non-object body is rejected.
    pub fn apply_update(&self, body: &Value) -> Result<SessionUiStateView, String> {
        let ops = parse_update(body)?;
        let mut guard = self.state.lock();
        let mut next = guard.clone();
        if ops.is_empty() || !apply_ops(&mut next, &ops) {
            return Ok(guard.view());
        }
        next.revision = next.revision.saturating_add(1);
        persist_state(&self.path, &next)?;
        *guard = next;
        Ok(guard.view())
    }

    /// Remove ids from all buckets (called after deleting sessions).
    pub fn remove_ids(&self, ids: &[String]) -> Result<SessionUiStateView, String> {
        if ids.is_empty() {
            return Ok(self.view());
        }
        let mut guard = self.state.lock();
        let mut next = guard.clone();
        for id in ids {
            let Some(id) = valid_session_id(id) else {
                continue;
            };
            next.pinned_session_ids.retain(|existing| existing != &id);
            next.archived_session_ids.retain(|existing| existing != &id);
            next.unread_session_ids.retain(|existing| existing != &id);
        }
        if *guard == next {
            return Ok(guard.view());
        }
        next.revision = next.revision.saturating_add(1);
        persist_state(&self.path, &next)?;
        *guard = next;
        Ok(guard.view())
    }

    pub fn clear(&self) -> Result<SessionUiStateView, String> {
        let mut guard = self.state.lock();
        if *guard == PersistedSessionUiState::default() {
            return Ok(guard.view());
        }
        let mut next = PersistedSessionUiState::default();
        next.revision = guard.revision.saturating_add(1);
        persist_state(&self.path, &next)?;
        *guard = next;
        Ok(guard.view())
    }
}

fn load_state(path: &Path) -> PersistedSessionUiState {
    let Ok(text) = std::fs::read_to_string(path) else {
        return PersistedSessionUiState::default();
    };
    let Ok(parsed) = serde_json::from_str::<PersistedSessionUiState>(&text) else {
        return PersistedSessionUiState::default();
    };
    if parsed.version != STATE_VERSION {
        return PersistedSessionUiState::default();
    }
    parsed.normalized()
}

fn persist_state(path: &Path, state: &PersistedSessionUiState) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("session-ui-state.json");
    let temporary = parent.join(format!(
        ".{}-{}.tmp",
        file_name,
        uuid::Uuid::new_v4()
    ));
    let bytes = serde_json::to_vec_pretty(state).map_err(|error| error.to_string())?;
    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store(temp: &tempfile::TempDir) -> SessionUiStateStore {
        SessionUiStateStore::new(temp.path().join("session-ui-state.json"))
    }

    #[test]
    fn pin_archive_unread_persist_and_restore_across_restart() {
        let temp = tempfile::tempdir().unwrap();
        let first = store(&temp);
        assert_eq!(first.view().revision, 0);

        let view = first
            .apply_update(&json!({
                "set": [
                    {"id": "s1", "pinned": true, "unread": true},
                    {"id": "s2", "archived": true}
                ]
            }))
            .unwrap();
        assert_eq!(view.revision, 1);
        assert_eq!(view.pinned_session_ids, vec!["s1"]);
        assert_eq!(view.unread_session_ids, vec!["s1"]);
        assert_eq!(view.archived_session_ids, vec!["s2"]);

        // A fresh store reads the same document back.
        let reopened = store(&temp);
        let restored = reopened.view();
        assert_eq!(restored.revision, 1);
        assert_eq!(restored.pinned_session_ids, vec!["s1"]);
        assert_eq!(restored.archived_session_ids, vec!["s2"]);
        assert_eq!(restored.unread_session_ids, vec!["s1"]);

        // Restore clears archive while keeping other flags.
        let restored = reopened
            .apply_update(&json!({"restore": ["s2"]}))
            .unwrap();
        assert_eq!(restored.revision, 2);
        assert!(restored.archived_session_ids.is_empty());
        assert!(store(&temp).view().archived_session_ids.is_empty());

        // No-op updates do not bump revision or rewrite.
        let noop = reopened
            .apply_update(&json!({"set": [{"id": "s2", "archived": false}]}))
            .unwrap();
        assert_eq!(noop.revision, 2);

        // Removing ids prunes all buckets.
        let pruned = reopened.remove_ids(&["s1".to_string(), "s2".to_string()]).unwrap();
        assert_eq!(pruned.revision, 3);
        assert!(pruned.pinned_session_ids.is_empty());
        assert!(pruned.unread_session_ids.is_empty());
        assert!(pruned.archived_session_ids.is_empty());
    }

    #[test]
    fn invalid_input_is_tolerated_without_corrupting_state() {
        let temp = tempfile::tempdir().unwrap();
        let store = store(&temp);
        let view = store
            .apply_update(&json!({
                "set": [
                    null,
                    {"id": ""},
                    {"id": "../escape", "pinned": true},
                    {"id": "ok", "pinned": "yes", "unknown": 1},
                    {"id": "u1", "unread": true},
                    {"id": "u1", "unread": true}
                ]
            }))
            .unwrap();
        assert_eq!(view.pinned_session_ids, Vec::<String>::new());
        assert_eq!(view.unread_session_ids, vec!["u1"]);
        assert_eq!(view.revision, 1);

        assert!(store.apply_update(&json!(["not", "an", "object"])).is_err());
        let after_bad = store.apply_update(&json!({"set": "bad", "restore": 7})).unwrap();
        assert_eq!(after_bad.revision, 1);
        assert_eq!(after_bad.unread_session_ids, vec!["u1"]);

        // Corrupt file falls back to an empty state instead of panicking.
        std::fs::write(store.path(), b"{not json").unwrap();
        let reopened = SessionUiStateStore::new(store.path());
        assert_eq!(reopened.view(), SessionUiStateView::default());
    }
}
