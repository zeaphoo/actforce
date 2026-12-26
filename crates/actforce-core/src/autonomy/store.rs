//! Single-document JSON persistence for [`AutonomyState`].
//!
//! Layout:
//!
//! ```text
//! <root>/agents/<agent_id>.json
//! ```
//!
//! `<root>` is supplied explicitly via [`AutonomyStateStore::new`] (tests use
//! a temporary directory). [`AutonomyStateStore::from_data_root`] places the
//! root at `<data_root>/autonomy`, matching the production data directory
//! convention, and [`AutonomyStateStore::from_global`] derives it from the
//! process configuration without being required by the store itself.
//!
//! Writes are serialized per store instance (clones share the lock) and use a
//! same-directory temporary file followed by an atomic rename. Agent ids are
//! restricted to `[A-Za-z0-9_-]` so they can never escape the agents
//! directory.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;
use serde::Serialize;

use super::journal::AutonomyControllerJournal;
use super::state::{
    now_iso, AutonomyActor, AutonomyError, AutonomyPatch, AutonomyRole, AutonomyState,
};

const MAX_AGENT_ID_LEN: usize = 128;

#[derive(Debug)]
struct StoreInner {
    root: PathBuf,
    lock: Mutex<()>,
}

/// File-backed autonomy state store.
#[derive(Debug, Clone)]
pub struct AutonomyStateStore {
    inner: Arc<StoreInner>,
}

impl AutonomyStateStore {
    /// Create a store rooted at `root`; states live under `root/agents`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            inner: Arc::new(StoreInner {
                root: root.into(),
                lock: Mutex::new(()),
            }),
        }
    }

    /// Create a store at `<data_root>/autonomy`.
    pub fn from_data_root(data_root: impl AsRef<Path>) -> Self {
        Self::new(data_root.as_ref().join("autonomy"))
    }

    /// Create a store from the process-wide ActForce data directory
    /// (`<CONFIG.data_root>/autonomy`). Prefer explicit roots in tests.
    pub fn from_global() -> Self {
        Self::from_data_root(&crate::config::CONFIG.data_root)
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    pub fn agents_dir(&self) -> PathBuf {
        self.inner.root.join("agents")
    }

    /// Validate an agent id for safe use as a file name.
    pub fn validate_agent_id(agent_id: &str) -> Result<(), AutonomyError> {
        if agent_id.is_empty() || agent_id.len() > MAX_AGENT_ID_LEN {
            return Err(AutonomyError::InvalidAgentId(agent_id.to_string()));
        }
        if !agent_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(AutonomyError::InvalidAgentId(agent_id.to_string()));
        }
        Ok(())
    }

    /// Resolve the state file path for `agent_id`, rejecting path traversal.
    pub fn agent_path(&self, agent_id: &str) -> Result<PathBuf, AutonomyError> {
        Self::validate_agent_id(agent_id)?;
        Ok(self.agents_dir().join(format!("{agent_id}.json")))
    }

    /// Resolve the controller journal path for `agent_id`.
    pub fn controller_journal_path(&self, agent_id: &str) -> Result<PathBuf, AutonomyError> {
        Self::validate_agent_id(agent_id)?;
        Ok(self
            .agents_dir()
            .join(format!("{agent_id}.controller.json")))
    }

    /// Load the controller journal for `agent_id` if one exists.
    pub fn load_controller_journal(
        &self,
        agent_id: &str,
    ) -> Result<Option<AutonomyControllerJournal>, AutonomyError> {
        let path = self.controller_journal_path(agent_id)?;
        let _guard = self.inner.lock.lock();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(AutonomyError::Io(error)),
        };
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
            AutonomyError::CorruptJournal {
                path: path.display().to_string(),
                message: error.to_string(),
            }
        })?;
        if !value.is_object() {
            return Err(AutonomyError::CorruptJournal {
                path: path.display().to_string(),
                message: "expected a JSON object".to_string(),
            });
        }
        let mut journal: AutonomyControllerJournal =
            serde_json::from_value(value).map_err(|error| AutonomyError::CorruptJournal {
                path: path.display().to_string(),
                message: error.to_string(),
            })?;
        if journal.agent_id.is_empty() {
            journal.agent_id = agent_id.to_string();
        } else if journal.agent_id != agent_id {
            return Err(AutonomyError::CorruptJournal {
                path: path.display().to_string(),
                message: format!(
                    "agentId mismatch: file is for {:?}, expected {:?}",
                    journal.agent_id, agent_id
                ),
            });
        }
        Ok(Some(journal))
    }

    /// Atomically persist the controller journal for `journal.agent_id`.
    pub fn save_controller_journal(
        &self,
        journal: &AutonomyControllerJournal,
    ) -> Result<(), AutonomyError> {
        Self::validate_agent_id(&journal.agent_id)?;
        let path = self.controller_journal_path(&journal.agent_id)?;
        let _guard = self.inner.lock.lock();
        atomic_write_json(&path, journal)
    }

    /// Delete the controller journal for `agent_id` if present.
    pub fn delete_controller_journal(&self, agent_id: &str) -> Result<bool, AutonomyError> {
        let path = self.controller_journal_path(agent_id)?;
        let _guard = self.inner.lock.lock();
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(AutonomyError::Io(error)),
        }
    }

    /// Create a new state document. Fails if the agent already exists.
    pub fn create(&self, state: &AutonomyState) -> Result<(), AutonomyError> {
        Self::validate_agent_id(&state.agent_id)?;
        let path = self.agent_path(&state.agent_id)?;
        let _guard = self.inner.lock.lock();
        if path.exists() {
            return Err(AutonomyError::AlreadyExists(state.agent_id.clone()));
        }
        atomic_write_json(&path, state)
    }

    /// Load a state document from disk.
    pub fn load(&self, agent_id: &str) -> Result<AutonomyState, AutonomyError> {
        let _guard = self.inner.lock.lock();
        self.load_unlocked(agent_id)
    }

    /// Whether a state document exists for `agent_id`.
    pub fn exists(&self, agent_id: &str) -> Result<bool, AutonomyError> {
        let path = self.agent_path(agent_id)?;
        let _guard = self.inner.lock.lock();
        Ok(path.is_file())
    }

    /// List all persisted states, sorted by `agent_id`.
    pub fn list(&self) -> Result<Vec<AutonomyState>, AutonomyError> {
        let dir = self.agents_dir();
        let _guard = self.inner.lock.lock();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut ids: Vec<String> = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            // Skip temporary or hidden files created during atomic writes and
            // the controller runtime journal companion files.
            if name.starts_with('.') || name.ends_with(".controller.json") {
                continue;
            }
            let Some(stem) = name.strip_suffix(".json") else {
                continue;
            };
            Self::validate_agent_id(stem)?;
            ids.push(stem.to_string());
        }
        ids.sort();
        let mut states = Vec::with_capacity(ids.len());
        for id in ids {
            states.push(self.load_unlocked(&id)?);
        }
        Ok(states)
    }

    /// List persisted agent ids, sorted.
    pub fn list_ids(&self) -> Result<Vec<String>, AutonomyError> {
        Ok(self.list()?.into_iter().map(|state| state.agent_id).collect())
    }

    /// Delete a state document. Returns `true` when a file was removed.
    pub fn delete(&self, agent_id: &str) -> Result<bool, AutonomyError> {
        let path = self.agent_path(agent_id)?;
        let journal_path = self.controller_journal_path(agent_id)?;
        let _guard = self.inner.lock.lock();
        let removed_state = match fs::remove_file(&path) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(AutonomyError::Io(error)),
        };
        let removed_journal = match fs::remove_file(&journal_path) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(AutonomyError::Io(error)),
        };
        Ok(removed_state || removed_journal)
    }

    /// Compare-and-swap save.
    ///
    /// The on-disk revision must equal `expected_revision`; otherwise no write
    /// happens and [`AutonomyError::RevisionConflict`] carries the current
    /// revision. On success the returned state is the persisted state. Unless
    /// the caller already advanced the revision (e.g. via
    /// [`AutonomyState::apply_update`]), it is bumped to `expected + 1` and
    /// `updated_at` is refreshed.
    pub fn save_with_revision(
        &self,
        state: &AutonomyState,
        expected_revision: u64,
    ) -> Result<AutonomyState, AutonomyError> {
        Self::validate_agent_id(&state.agent_id)?;
        let _guard = self.inner.lock.lock();

        let current = self.load_unlocked(&state.agent_id)?;
        if current.revision != expected_revision {
            return Err(AutonomyError::RevisionConflict {
                expected: expected_revision,
                current: current.revision,
            });
        }
        if state.agent_id != current.agent_id {
            return Err(AutonomyError::InvalidUpdate(format!(
                "state agent id mismatch: {} vs {}",
                state.agent_id, current.agent_id
            )));
        }

        let mut next = state.clone();
        if next.revision <= expected_revision {
            let next_revision = expected_revision
                .checked_add(1)
                .ok_or_else(|| AutonomyError::InvalidUpdate("revision counter overflow".into()))?;
            next.revision = next_revision;
            next.updated_at = now_iso();
        }
        if next.updated_at.is_empty() {
            next.updated_at = now_iso();
        }

        let path = self.agent_path(&next.agent_id)?;
        atomic_write_json(&path, &next)?;
        Ok(next)
    }

    /// Load, apply a role-scoped patch, and CAS-save once. Returns
    /// [`AutonomyError::RevisionConflict`] when another writer won the race;
    /// callers can retry with [`Self::apply_role_update_with_retry`] or
    /// [`Self::update_with_retry`].
    pub fn apply_role_update(
        &self,
        agent_id: &str,
        role: AutonomyRole,
        patch: AutonomyPatch,
    ) -> Result<AutonomyState, AutonomyError> {
        self.apply_update(agent_id, AutonomyActor::from(role), patch)
    }

    /// Load, apply an actor-scoped patch, and CAS-save once.
    pub fn apply_update(
        &self,
        agent_id: &str,
        actor: AutonomyActor,
        patch: AutonomyPatch,
    ) -> Result<AutonomyState, AutonomyError> {
        let current = self.load(agent_id)?;
        let expected = current.revision;
        let mut next = current;
        next.apply_update(actor, patch)?;
        self.save_with_revision(&next, expected)
    }

    /// Apply a role-scoped patch with bounded retries. On every attempt the
    /// state is re-read from disk and the patch re-applied to the fresh state.
    pub fn apply_role_update_with_retry(
        &self,
        agent_id: &str,
        role: AutonomyRole,
        patch: AutonomyPatch,
        max_attempts: usize,
    ) -> Result<AutonomyState, AutonomyError> {
        self.apply_update_with_retry(agent_id, AutonomyActor::from(role), patch, max_attempts)
    }

    /// Apply an actor-scoped patch with bounded retries.
    pub fn apply_update_with_retry(
        &self,
        agent_id: &str,
        actor: AutonomyActor,
        patch: AutonomyPatch,
        max_attempts: usize,
    ) -> Result<AutonomyState, AutonomyError> {
        self.update_with_retry(agent_id, max_attempts, move |state| {
            state.apply_update(actor, patch.clone())
        })
    }

    /// Bounded optimistic retry helper.
    ///
    /// Each attempt loads the latest state from disk, invokes `mutate` on that
    /// fresh copy, and saves with CAS using the revision that was loaded. A
    /// [`AutonomyError::RevisionConflict`] triggers a retry from a fresh load;
    /// other errors stop immediately. If all `max_attempts` conflict, the last
    /// conflict is returned and nothing is overwritten.
    pub fn update_with_retry<F>(
        &self,
        agent_id: &str,
        max_attempts: usize,
        mut mutate: F,
    ) -> Result<AutonomyState, AutonomyError>
    where
        F: FnMut(&mut AutonomyState) -> Result<(), AutonomyError>,
    {
        Self::validate_agent_id(agent_id)?;
        let attempts = max_attempts.max(1);
        let mut last_conflict: Option<(u64, u64)> = None;

        for _ in 0..attempts {
            let mut state = self.load(agent_id)?;
            let expected = state.revision;
            mutate(&mut state)?;
            match self.save_with_revision(&state, expected) {
                Ok(saved) => return Ok(saved),
                Err(AutonomyError::RevisionConflict { expected, current }) => {
                    last_conflict = Some((expected, current));
                }
                Err(error) => return Err(error),
            }
        }

        let (expected, current) = last_conflict.unwrap_or((0, 0));
        Err(AutonomyError::RevisionConflict { expected, current })
    }

    fn load_unlocked(&self, agent_id: &str) -> Result<AutonomyState, AutonomyError> {
        let path = self.agent_path(agent_id)?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(AutonomyError::NotFound(agent_id.to_string()));
            }
            Err(error) => return Err(AutonomyError::Io(error)),
        };
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|error| AutonomyError::CorruptState {
                path: path.display().to_string(),
                message: error.to_string(),
            })?;
        if !value.is_object() {
            return Err(AutonomyError::CorruptState {
                path: path.display().to_string(),
                message: "expected a JSON object".to_string(),
            });
        }
        let mut state: AutonomyState =
            serde_json::from_value(value).map_err(|error| AutonomyError::CorruptState {
                path: path.display().to_string(),
                message: error.to_string(),
            })?;
        if state.agent_id.is_empty() {
            // Compatibility with older documents that omitted `agentId`.
            state.agent_id = agent_id.to_string();
        } else if state.agent_id != agent_id {
            return Err(AutonomyError::CorruptState {
                path: path.display().to_string(),
                message: format!(
                    "agentId mismatch: file is for {:?}, expected {:?}",
                    state.agent_id, agent_id
                ),
            });
        }
        Ok(state)
    }
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), AutonomyError> {
    let parent = path.parent().ok_or_else(|| {
        AutonomyError::InvalidUpdate(format!("state path has no parent: {}", path.display()))
    })?;
    fs::create_dir_all(parent)?;
    let payload =
        serde_json::to_vec_pretty(value).map_err(|error| AutonomyError::Serialization(error.to_string()))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state.json");
    let temp_path = parent.join(format!(
        ".{file_name}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));

    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp_path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(AutonomyError::Io(error));
    }
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(AutonomyError::Io(error));
    }
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autonomy::state::{
        AutonomyPatch, AutonomyStatus, ExecutionPatch, ExecutionState, ExecutionStatus, RoleSessions,
    };
    use std::sync::Arc;

    fn store() -> (tempfile::TempDir, AutonomyStateStore) {
        let temp = tempfile::tempdir().unwrap();
        let store = AutonomyStateStore::new(temp.path().join("autonomy"));
        (temp, store)
    }

    fn sample_state(id: &str) -> AutonomyState {
        let mut state = AutonomyState::new(id);
        state.goal = "build feature".into();
        state.rules = vec!["rule-1".into()];
        state.plan = vec!["plan-1".into()];
        state.interaction_summary = "summary-1".into();
        state.execution = ExecutionState {
            status: ExecutionStatus::Running,
            directive: "run tests".into(),
            result: String::new(),
            error: String::new(),
            blocked: false,
            blocked_reason: String::new(),
            attempts: 1,
            updated_at: Some("2026-01-01T00:00:00.000Z".into()),
        };
        state.sessions = RoleSessions {
            interaction: Some("session-int".into()),
            thinking: Some("session-think".into()),
            execution: Some("session-exec".into()),
        };
        state.next_think_at = Some("2026-01-01T00:10:00.000Z".into());
        state.last_activity_at = Some("2026-01-01T00:00:00.000Z".into());
        state.revision = 3;
        state.updated_at = "2026-01-01T00:00:00.000Z".into();
        state
    }

    #[test]
    fn file_persistence_roundtrip_and_restart_load() {
        let (_temp, store) = store();
        let state = sample_state("agent-1");
        store.create(&state).unwrap();
        assert!(store.exists("agent-1").unwrap());
        assert!(!store.exists("agent-2").unwrap());

        let loaded = store.load("agent-1").unwrap();
        assert_eq!(loaded, state);

        // A new store instance pointing at the same root simulates restart.
        let restarted = AutonomyStateStore::new(store.root().to_path_buf());
        assert_eq!(restarted.load("agent-1").unwrap(), state);
        assert_eq!(restarted.list_ids().unwrap(), vec!["agent-1".to_string()]);
        assert_eq!(restarted.list().unwrap(), vec![state.clone()]);

        // No temp files are left behind after atomic writes.
        let names: Vec<String> = std::fs::read_dir(restarted.agents_dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["agent-1.json".to_string()]);
    }

    #[test]
    fn create_rejects_duplicates_and_delete_removes() {
        let (_temp, store) = store();
        let state = sample_state("agent-1");
        store.create(&state).unwrap();
        let err = store.create(&state).unwrap_err();
        assert!(matches!(err, AutonomyError::AlreadyExists(_)));

        assert!(store.delete("agent-1").unwrap());
        assert!(!store.delete("agent-1").unwrap());
        assert!(!store.exists("agent-1").unwrap());
        let err = store.load("agent-1").unwrap_err();
        assert!(matches!(err, AutonomyError::NotFound(_)));
    }

    #[test]
    fn controller_session_ids_and_status_persist() {
        let (_temp, store) = store();
        let state = AutonomyState::new("agent-1");
        store.create(&state).unwrap();

        let sessions = RoleSessions {
            interaction: Some("int-1".into()),
            thinking: Some("think-1".into()),
            execution: Some("exec-1".into()),
        };
        let updated = store
            .apply_role_update(
                "agent-1",
                AutonomyRole::Interaction,
                AutonomyPatch {
                    goal: Some("new goal".into()),
                    rules: Some(vec!["r".into()]),
                    interaction_summary: Some("summary".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated.revision, 1);

        let updated = store
            .apply_update(
                "agent-1",
                AutonomyActor::Controller,
                AutonomyPatch {
                    status: Some(AutonomyStatus::Paused),
                    sessions: Some(sessions.clone()),
                    next_think_at: Some(Some("2026-04-01T00:00:00.000Z".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.status, AutonomyStatus::Paused);
        assert_eq!(updated.sessions, sessions);

        let reloaded = store.load("agent-1").unwrap();
        assert_eq!(reloaded, updated);
        assert_eq!(reloaded.sessions.interaction.as_deref(), Some("int-1"));
        assert_eq!(reloaded.sessions.thinking.as_deref(), Some("think-1"));
        assert_eq!(reloaded.sessions.execution.as_deref(), Some("exec-1"));
    }

    #[test]
    fn stale_revision_is_rejected_without_overwriting_newer_state() {
        let (_temp, store) = store();
        let initial = sample_state("agent-1");
        store.create(&initial).unwrap();

        // Two concurrent writers both load revision 3.
        let mut first = store.load("agent-1").unwrap();
        first
            .apply_role_update(
                AutonomyRole::Interaction,
                AutonomyPatch { goal: Some("first goal".into()), ..Default::default() },
            )
            .unwrap();
        let saved_first = store.save_with_revision(&first, 3).unwrap();
        assert_eq!(saved_first.revision, 4);

        let mut second = store.load("agent-1").unwrap(); // now revision 4
        second
            .apply_role_update(
                AutonomyRole::Thinking,
                AutonomyPatch { plan: Some(vec!["second plan".into()]), ..Default::default() },
            )
            .unwrap();
        // Simulate the stale writer using expected revision 3.
        let stale = sample_state("agent-1");
        let err = store.save_with_revision(&stale, 3).unwrap_err();
        match err {
            AutonomyError::RevisionConflict { expected, current } => {
                assert_eq!(expected, 3);
                assert_eq!(current, 4);
            }
            other => panic!("expected RevisionConflict, got {other:?}"),
        }
        // Newer state is untouched.
        let on_disk = store.load("agent-1").unwrap();
        assert_eq!(on_disk.goal, "first goal");
        assert_eq!(on_disk.revision, 4);
    }

    #[test]
    fn update_with_retry_rereads_and_merges_after_conflict() {
        let (_temp, store) = store();
        let initial = sample_state("agent-1");
        store.create(&initial).unwrap();

        // Max attempts 1 surfaces the conflict and leaves disk unchanged.
        let store_for_inject = store.clone();
        let mut injected = false;
        let err = store
            .update_with_retry("agent-1", 1, |state| {
                if !injected {
                    injected = true;
                    // Simulate another writer winning between our load and save.
                    let mut other = store_for_inject.load("agent-1")?;
                    let expected = other.revision;
                    other
                        .apply_role_update(
                            AutonomyRole::Interaction,
                            AutonomyPatch { goal: Some("winner goal".into()), ..Default::default() },
                        )?;
                    store_for_inject.save_with_revision(&other, expected)?;
                }
                state.apply_role_update(
                    AutonomyRole::Thinking,
                    AutonomyPatch { plan: Some(vec!["retry plan".into()]), ..Default::default() },
                )
            })
            .unwrap_err();
        assert!(matches!(err, AutonomyError::RevisionConflict { expected: 3, current: 4 }));
        let on_disk = store.load("agent-1").unwrap();
        assert_eq!(on_disk.goal, "winner goal");
        assert_eq!(on_disk.plan, vec!["plan-1"]);

        // With retries the closure is re-applied to fresh state and both
        // writers' changes are preserved.
        let store_for_inject = store.clone();
        let mut injected = false;
        let saved = store
            .update_with_retry("agent-1", 4, |state| {
                if !injected {
                    injected = true;
                    let mut other = store_for_inject.load("agent-1")?;
                    let expected = other.revision;
                    other
                        .apply_role_update(
                            AutonomyRole::Interaction,
                            AutonomyPatch {
                                rules: Some(vec!["rule-1".into(), "rule-2".into()]),
                                ..Default::default()
                            },
                        )?;
                    store_for_inject.save_with_revision(&other, expected)?;
                }
                state.apply_role_update(
                    AutonomyRole::Thinking,
                    AutonomyPatch { plan: Some(vec!["merged plan".into()]), ..Default::default() },
                )
            })
            .unwrap();
        assert_eq!(saved.goal, "winner goal");
        assert_eq!(saved.rules, vec!["rule-1", "rule-2"]);
        assert_eq!(saved.plan, vec!["merged plan"]);
        assert_eq!(saved.revision, 6);

        let reloaded = store.load("agent-1").unwrap();
        assert_eq!(reloaded, saved);
    }

    #[test]
    fn concurrent_updates_merge_without_lost_writes() {
        let (_temp, store) = store();
        store.create(&AutonomyState::new("agent-1")).unwrap();

        let threads = 4usize;
        let per_thread = 10usize;
        let mut handles = Vec::new();
        for thread_idx in 0..threads {
            let store = store.clone();
            handles.push(std::thread::spawn(move || {
                for item_idx in 0..per_thread {
                    store
                        .update_with_retry("agent-1", 200, |state| {
                            let rule = format!("t{thread_idx}-r{item_idx}");
                            let mut rules = state.rules.clone();
                            rules.push(rule);
                            state.apply_role_update(
                                AutonomyRole::Interaction,
                                AutonomyPatch { rules: Some(rules), ..Default::default() },
                            )
                        })
                        .unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let state = store.load("agent-1").unwrap();
        assert_eq!(state.rules.len(), threads * per_thread);
        assert_eq!(state.revision, (threads * per_thread) as u64);
        let unique: std::collections::HashSet<_> = state.rules.iter().collect();
        assert_eq!(unique.len(), threads * per_thread);
    }

    #[test]
    fn role_permissions_are_enforced_through_store() {
        let (_temp, store) = store();
        store.create(&AutonomyState::new("agent-1")).unwrap();

        let err = store
            .apply_role_update(
                "agent-1",
                AutonomyRole::Execution,
                AutonomyPatch { goal: Some("hacked".into()), ..Default::default() },
            )
            .unwrap_err();
        assert!(matches!(err, AutonomyError::PermissionDenied { .. }));

        let err = store
            .apply_role_update(
                "agent-1",
                AutonomyRole::Interaction,
                AutonomyPatch {
                    execution: Some(ExecutionPatch { result: Some("fake".into()), ..Default::default() }),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, AutonomyError::PermissionDenied { .. }));

        let err = store
            .apply_role_update(
                "agent-1",
                AutonomyRole::Thinking,
                AutonomyPatch { goal: Some("hacked".into()), ..Default::default() },
            )
            .unwrap_err();
        assert!(matches!(err, AutonomyError::PermissionDenied { .. }));

        let state = store.load("agent-1").unwrap();
        assert_eq!(state.goal, "");
        assert_eq!(state.revision, 0);

        // Allowed execution write works.
        let state = store
            .apply_role_update(
                "agent-1",
                AutonomyRole::Execution,
                AutonomyPatch {
                    execution: Some(ExecutionPatch {
                        status: Some(ExecutionStatus::Completed),
                        result: Some("done".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(state.execution.status, ExecutionStatus::Completed);
        assert_eq!(state.execution.result, "done");
        assert_eq!(state.revision, 1);
    }

    #[test]
    fn invalid_agent_ids_are_rejected() {
        let (temp, store) = store();
        for bad in ["", ".", "..", "../escape", "a/b", "a\\b", "a.b", "a b", &"x".repeat(129)] {
            let err = store.agent_path(bad).unwrap_err();
            assert!(matches!(err, AutonomyError::InvalidAgentId(_)), "id={bad:?}");
            assert!(matches!(store.load(bad), Err(AutonomyError::InvalidAgentId(_))));
            assert!(matches!(store.exists(bad), Err(AutonomyError::InvalidAgentId(_))));
            assert!(matches!(store.delete(bad), Err(AutonomyError::InvalidAgentId(_))));
            let mut state = AutonomyState::new(bad);
            state.updated_at = String::new();
            assert!(matches!(store.create(&state), Err(AutonomyError::InvalidAgentId(_))));
        }
        // Nothing escaped the agents directory.
        assert!(!temp.path().join("escape.json").exists());
    }

    #[test]
    fn corrupt_or_mismatched_files_return_errors_without_panic() {
        let (_temp, store) = store();
        let dir = store.agents_dir();
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("broken.json"), "{ not valid json").unwrap();
        let err = store.load("broken").unwrap_err();
        assert!(matches!(err, AutonomyError::CorruptState { .. }), "{err}");

        let mut other = AutonomyState::new("other-agent");
        other.updated_at = "2026-01-01T00:00:00.000Z".into();
        std::fs::write(
            dir.join("mismatch.json"),
            serde_json::to_vec(&other).unwrap(),
        )
        .unwrap();
        let err = store.load("mismatch").unwrap_err();
        assert!(matches!(err, AutonomyError::CorruptState { .. }), "{err}");

        // Wrong shape errors as corrupt, not panic.
        std::fs::write(dir.join("wrong-shape.json"), "[]").unwrap();
        let err = store.load("wrong-shape").unwrap_err();
        assert!(matches!(err, AutonomyError::CorruptState { .. }), "{err}");

        // Partial legacy document loads with defaults and adopts the file id.
        std::fs::write(
            dir.join("legacy.json"),
            br#"{"goal":"old","revision":2}"#,
        )
        .unwrap();
        let legacy = store.load("legacy").unwrap();
        assert_eq!(legacy.agent_id, "legacy");
        assert_eq!(legacy.goal, "old");
        assert_eq!(legacy.revision, 2);
        assert_eq!(legacy.status, AutonomyStatus::Active);

        // `list` surfaces corruption instead of silently hiding it.
        assert!(matches!(store.list(), Err(AutonomyError::CorruptState { .. })));
    }

    #[test]
    fn from_data_root_uses_autonomy_subdirectory() {
        let temp = tempfile::tempdir().unwrap();
        let store = AutonomyStateStore::from_data_root(temp.path());
        assert_eq!(store.root(), temp.path().join("autonomy"));
        assert_eq!(store.agents_dir(), temp.path().join("autonomy").join("agents"));

        let state = sample_state("nested-agent");
        store.create(&state).unwrap();
        assert!(temp
            .path()
            .join("autonomy")
            .join("agents")
            .join("nested-agent.json")
            .is_file());
    }

    #[test]
    fn shared_store_handle_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<AutonomyStateStore>();
        let (_temp, store) = store();
        let cloned = store.clone();
        assert_eq!(cloned.root(), store.root());
        let _ = Arc::new(store);
    }
}
