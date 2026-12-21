//! Per-turn directory checkpoints backed by fodelta.

pub mod diff;
pub mod fodelta;
pub mod manager;
pub mod status;
pub mod store;

pub use manager::CheckpointManager;

use std::sync::{Arc, OnceLock};

pub fn shared_manager() -> Arc<CheckpointManager> {
    static MANAGER: OnceLock<Arc<CheckpointManager>> = OnceLock::new();
    MANAGER
        .get_or_init(|| Arc::new(CheckpointManager::new()))
        .clone()
}

pub fn global_manager() -> &'static CheckpointManager {
    static MANAGER: OnceLock<CheckpointManager> = OnceLock::new();
    MANAGER.get_or_init(CheckpointManager::new)
}

/// Hook called after a session run settles. Commits a turn when the worktree
/// changed and appends the checkpoint record to the session file.
/// Commit a settled QuickPI run through the live harness `Session` so the
/// checkpoint custom entry updates both the file and the in-memory leaf.
pub async fn on_run_settled_with_session(
    path: &std::path::Path,
    session: &quickpi_harness::session::Session,
) -> anyhow::Result<Option<crate::sessions::custom::CheckpointRecord>> {
    let manager = shared_manager();
    let path_buf = path.to_path_buf();
    let record = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<crate::sessions::custom::CheckpointRecord>> {
        let session_file = crate::sessions::codec::read_session(&path_buf)?;
        let cwd = std::path::PathBuf::from(&session_file.header.cwd);
        if !cwd.is_dir() {
            return Ok(None);
        }
        let records = manager.records(&path_buf)?;
        if crate::sessions::custom::checkpoint_baseline(&records).is_none() {
            manager.ensure_baseline(&path_buf, &cwd, session_file.leaf_id())?;
        }
        let after = crate::sessions::last_assistant_entry_id(&session_file)
            .or_else(|| session_file.leaf_id());
        manager.commit_turn_record(&path_buf, &cwd, session_file.id(), after)
    })
    .await
    .map_err(|error| anyhow::anyhow!("checkpoint task failed: {error}"))??;
    if let Some(record) = &record {
        let data = serde_json::to_value(record)?;
        session
            .append_custom_entry("actforce:checkpoints", Some(data))
            .await
            .map_err(|error| anyhow::anyhow!("append checkpoint entry failed: {error}"))?;
    }
    Ok(record)
}

pub async fn on_run_settled(
    _registry: &crate::agent_runtime::AgentRegistry,
    path: &std::path::Path,
) -> anyhow::Result<Option<crate::sessions::custom::CheckpointRecord>> {
    let manager = shared_manager();
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || -> anyhow::Result<Option<crate::sessions::custom::CheckpointRecord>> {
        let session = crate::sessions::codec::read_session(&path)?;
        let cwd = std::path::PathBuf::from(&session.header.cwd);
        if !cwd.is_dir() {
            return Ok(None);
        }
        let records = manager.records(&path)?;
        if crate::sessions::custom::checkpoint_baseline(&records).is_none() {
            manager.ensure_baseline(&path, &cwd, session.leaf_id())?;
        }
        let after = crate::sessions::last_assistant_entry_id(&session)
            .or_else(|| session.leaf_id());
        manager.commit_turn(&path, &cwd, session.id(), after)
    })
    .await
    .map_err(|error| anyhow::anyhow!("checkpoint task failed: {error}"))?
}

/// Ensure the baseline before the first prompt of a session.
pub async fn ensure_baseline(path: &std::path::Path) -> anyhow::Result<Option<String>> {
    let manager = shared_manager();
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || -> anyhow::Result<Option<String>> {
        let session = crate::sessions::codec::read_session(&path)?;
        let cwd = std::path::PathBuf::from(&session.header.cwd);
        if !cwd.is_dir() {
            return Ok(None);
        }
        manager.ensure_baseline(&path, &cwd, session.leaf_id()).map(Some)
    })
    .await
    .map_err(|error| anyhow::anyhow!("checkpoint task failed: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::store::{marker_path, CheckpointStore, OpenStore, DOT_DIR};
    use super::CheckpointManager;

    #[test]
    fn checkpoint_store_states_are_reported_without_a_binary() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            CheckpointStore::open(temp.path()).unwrap(),
            OpenStore::NotInitialized
        );
        std::fs::create_dir(temp.path().join(DOT_DIR)).unwrap();
        assert_eq!(
            CheckpointStore::open(temp.path()).unwrap(),
            OpenStore::ForeignRepository
        );
    }

    #[test]
    fn ancestor_repository_is_not_widened() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join(DOT_DIR)).unwrap();
        let nested = temp.path().join("src");
        std::fs::create_dir(&nested).unwrap();
        assert_eq!(
            CheckpointStore::open(&nested).unwrap(),
            OpenStore::AncestorRepository
        );
    }

    #[test]
    fn marker_paths_live_in_dot_fodelta() {
        let temp = tempfile::tempdir().unwrap();
        assert!(marker_path(temp.path()).ends_with("actforce.json"));
        let manager = CheckpointManager::new();
        assert!(!manager.inspect(temp.path()).unwrap().is_ready());
    }

    #[test]
    fn checkpoint_manager_smoke_with_optional_binary() {
        let Ok(bin) = std::env::var("FODELTA_BIN") else {
            return;
        };
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path();
        let session_path = cwd.join("session.jsonl");
        std::fs::write(
            &session_path,
            "{\"type\":\"session\",\"version\":3,\"id\":\"s1\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"cwd\":\"test\"}\n",
        )
        .unwrap();
        let _ = &session_path;
        let manager = CheckpointManager::new();
        assert!(manager.records(&session_path).unwrap().is_empty());
        let cwd = temp.path().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let session_path = cwd.join("session.jsonl");
        std::fs::write(
            &session_path,
            format!(
                "{{\"type\":\"session\",\"version\":3,\"id\":\"s1\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"cwd\":\"{}\"}}\n",
                cwd.to_string_lossy()
            ),
        )
        .unwrap();
        let baseline = manager.ensure_baseline(&session_path, &cwd, None).unwrap();
        assert!(!baseline.is_empty());
        std::fs::write(cwd.join("a.txt"), "one").unwrap();
        let record = manager
            .commit_turn(&session_path, &cwd, "s1", Some("a1".into()))
            .unwrap()
            .expect("changed worktree must commit");
        assert_eq!(record.turn, 1);
        assert!(record.files.as_ref().is_some_and(|files| files.iter().any(|file| file.file_path.ends_with("a.txt"))));
        let _ = bin;
    }
}
