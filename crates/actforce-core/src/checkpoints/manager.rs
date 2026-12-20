//! Per-directory coordination for checkpoint initialization and commits.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use parking_lot::Mutex;

use super::store::{CheckpointStore, OpenStore, DOT_DIR};
use crate::sessions::custom::{
    append_checkpoint_entry, checkpoint_records, checkpoint_message_for, checkpoint_next_turn,
    CheckpointKind, CheckpointRecord,
};

#[derive(Debug, Default)]
pub struct CheckpointManager {
    locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckpointAvailability {
    Ready,
    NotInitialized,
    ForeignRepository,
    AncestorRepository,
    Unsupported(String),
}

impl CheckpointAvailability {
    pub fn from_open(open: &OpenStore) -> Self {
        match open {
            OpenStore::Ready(_) => Self::Ready,
            OpenStore::NotInitialized => Self::NotInitialized,
            OpenStore::ForeignRepository => Self::ForeignRepository,
            OpenStore::AncestorRepository => Self::AncestorRepository,
            OpenStore::Unsupported(error) => Self::Unsupported(error.clone()),
        }
    }
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::NotInitialized => "not_initialized",
            Self::ForeignRepository => "foreign_repository",
            Self::AncestorRepository => "ancestor_repository",
            Self::Unsupported(_) => "unsupported",
        }
    }
}

impl CheckpointManager {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_for(&self, cwd: &Path) -> Arc<Mutex<()>> {
        let key = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        let mut locks = self.locks.lock();
        locks
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn inspect(&self, cwd: &Path) -> Result<CheckpointAvailability> {
        Ok(CheckpointAvailability::from_open(&CheckpointStore::open(cwd)?))
    }

    pub fn ensure_baseline(
        &self,
        session_path: &Path,
        cwd: &Path,
        after_entry_id: Option<String>,
    ) -> Result<String> {
        let lock = self.lock_for(cwd);
        let _guard = lock.lock();
        let records = checkpoint_records(session_path)?;
        if let Some(baseline) = crate::sessions::custom::checkpoint_baseline(&records) {
            return Ok(baseline.oid.clone());
        }
        let store = match CheckpointStore::ensure(cwd)? {
            OpenStore::Ready(store) => store,
            OpenStore::NotInitialized => anyhow::bail!("checkpoint repository not initialized"),
            OpenStore::ForeignRepository => anyhow::bail!("the .fodelta directory is not managed by actforce"),
            OpenStore::AncestorRepository => anyhow::bail!("an ancestor directory owns a .fodelta repository"),
            OpenStore::Unsupported(error) => anyhow::bail!("{error}"),
        };
        let oid = store.ensure_baseline()?;
        let record = CheckpointRecord::baseline(cwd, oid.clone(), after_entry_id);
        append_checkpoint_entry(session_path, &record)?;
        Ok(oid)
    }

    pub fn commit_turn(
        &self,
        session_path: &Path,
        cwd: &Path,
        session_id: &str,
        after_entry_id: Option<String>,
    ) -> Result<Option<CheckpointRecord>> {
        let Some(record) = self.commit_turn_record(session_path, cwd, session_id, after_entry_id)? else {
            return Ok(None);
        };
        append_checkpoint_entry(session_path, &record)?;
        Ok(Some(record))
    }

    /// Commit the worktree turn and build its record without appending it to
    /// the session file. Callers that hold a live harness `Session` append the
    /// record through it so the in-memory leaf stays in step.
    pub fn commit_turn_record(
        &self,
        session_path: &Path,
        cwd: &Path,
        session_id: &str,
        after_entry_id: Option<String>,
    ) -> Result<Option<CheckpointRecord>> {
        let lock = self.lock_for(cwd);
        let _guard = lock.lock();
        let records = checkpoint_records(session_path)?;
        if crate::sessions::custom::checkpoint_baseline(&records).is_none() {
            return Ok(None);
        }
        let store = match CheckpointStore::open(cwd)? {
            OpenStore::Ready(store) => store,
            OpenStore::NotInitialized => anyhow::bail!("checkpoint repository not initialized"),
            OpenStore::ForeignRepository => anyhow::bail!("the .fodelta directory is not managed by actforce"),
            OpenStore::AncestorRepository => anyhow::bail!("an ancestor directory owns a .fodelta repository"),
            OpenStore::Unsupported(error) => anyhow::bail!("{error}"),
        };
        let turn = checkpoint_next_turn(&records);
        let message = checkpoint_message_for(turn, session_id);
        let Some(commit) = store.commit_turn(&message)? else {
            return Ok(None);
        };
        let files = store
            .changed_files(&commit.parent, Some(&commit.oid))
            .ok()
            .map(|files| {
                files
                    .into_iter()
                    .map(|file| crate::sessions::custom::CheckpointFileChange {
                        file_path: file.file_path,
                        status: file.status,
                        original_path: file.original_path,
                    })
                    .collect()
            });
        let mut record = CheckpointRecord::turn(
            cwd,
            turn,
            commit.parent,
            commit.oid,
            after_entry_id,
            message,
        );
        record.files = files;
        Ok(Some(record))
    }

    pub fn records(&self, session_path: &Path) -> Result<Vec<CheckpointRecord>> {
        checkpoint_records(session_path)
    }

    /// Recover a commit that landed before its session entry was written.
    pub fn reconcile(&self, session_path: &Path, cwd: &Path) -> Result<()> {
        let lock = self.lock_for(cwd);
        let _guard = lock.lock();
        self.reconcile_locked(session_path, cwd)
    }

    fn reconcile_locked(&self, session_path: &Path, cwd: &Path) -> Result<()> {
        let records = checkpoint_records(session_path)?;
        let Some(baseline) = crate::sessions::custom::checkpoint_baseline(&records) else {
            return Ok(());
        };
        let store = match CheckpointStore::open(cwd)? {
            OpenStore::Ready(store) => store,
            _ => return Ok(()),
        };
        let log = store.log_oneline()?;
        if !log.success() {
            return Ok(());
        }
        let session = crate::sessions::codec::read_session(session_path)?;
        let prefix = format!(
            "actforce: {} turn ",
            crate::sessions::custom::session_short(&session.header.id)
        );
        let known: std::collections::HashSet<String> =
            records.iter().map(|record| record.oid.clone()).collect();
        let after = crate::sessions::last_assistant_entry_id(&session)
            .or_else(|| session.leaf_id());
        let mut commits: Vec<(String, String)> = Vec::new();
        for line in String::from_utf8_lossy(&log.stdout).lines() {
            let Some((oid, message)) = line.split_once(' ') else { continue };
            if message.starts_with(&prefix) && !known.contains(oid) {
                commits.push((oid.to_string(), message.to_string()));
            }
        }
        commits.reverse();
        for (oid, message) in commits {
            let turn = message
                .rsplit(' ')
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            let record = CheckpointRecord {
                format: 1,
                cwd: cwd.to_string_lossy().into_owned(),
                kind: CheckpointKind::Turn,
                turn,
                oid: oid.clone(),
                parent: None,
                after_entry_id: after.clone(),
                message,
                created_at: chrono::Utc::now().to_rfc3339(),
                files: store.changed_files(&baseline.oid, Some(&oid)).ok().map(|files| {
                    files
                        .into_iter()
                        .map(|file| crate::sessions::custom::CheckpointFileChange {
                            file_path: file.file_path,
                            status: file.status,
                            original_path: file.original_path,
                        })
                        .collect()
                }),
            };
            append_checkpoint_entry(session_path, &record)?;
        }
        Ok(())
    }

    pub fn reset(&self, session_path: &Path, cwd: &Path) -> Result<String> {
        let lock = self.lock_for(cwd);
        let _guard = lock.lock();
        match CheckpointStore::open(cwd)? {
            OpenStore::Ready(_) => {
                fs::remove_dir_all(cwd.join(DOT_DIR))?;
            }
            OpenStore::NotInitialized => {}
            OpenStore::ForeignRepository | OpenStore::AncestorRepository => {
                anyhow::bail!("the .fodelta directory is not managed by actforce")
            }
            OpenStore::Unsupported(error) => anyhow::bail!("{error}"),
        }
        let store = match CheckpointStore::ensure(cwd)? {
            OpenStore::Ready(store) => store,
            _ => anyhow::bail!("the checkpoint repository could not be initialized"),
        };
        let oid = store.ensure_baseline()?;
        let session = crate::sessions::codec::read_session(session_path)?;
        let after = crate::sessions::last_assistant_entry_id(&session).or_else(|| session.leaf_id());
        append_checkpoint_entry(
            session_path,
            &CheckpointRecord::baseline(cwd, oid.clone(), after),
        )?;
        Ok(oid)
    }
}
