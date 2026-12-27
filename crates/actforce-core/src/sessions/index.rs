//! Session index cache: scans `<sessions_dir>/<encoded-cwd>/*.jsonl` and keeps
//! per-file rows keyed by path with mtime/size invalidation.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::sessions::codec::format_time;
use crate::sessions::repo_ops::{read_header_only_info, read_session_info, SessionInfo};
use crate::sessions::SessionConfig;

const INDEX_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectRef {
    pub id: String,
    pub name: String,
    pub root_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedInfo {
    size: u64,
    mtime_ms: u64,
    #[serde(default)]
    revision: String,
    /// Whether `info` came from a full transcript read (`summary = false`).
    /// Entries read header-only are re-read on the next detailed scan; a full
    /// read stays reusable even when `details_pending` is `Some(true)` because
    /// the session has no user message yet (e.g. automation execution logs).
    #[serde(default)]
    detailed: bool,
    info: SessionInfo,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    entries: HashMap<String, CachedInfo>,
}

/// Session list cache. The index is derived state: a missing, corrupt or stale
/// cache file only costs re-reading the session headers/transcripts.
pub struct SessionIndex {
    path: PathBuf,
    entries: Mutex<HashMap<String, CachedInfo>>,
    dirty: AtomicBool,
    last_persist: Mutex<SystemTime>,
    version: AtomicU64,
}

impl SessionIndex {
    pub fn new(config: &SessionConfig) -> Self {
        Self::from_cache_path(config.session_index_path())
    }

    pub fn from_cache_path(path: PathBuf) -> Self {
        let entries = load_index(&path);
        Self {
            path,
            entries: Mutex::new(entries),
            dirty: AtomicBool::new(false),
            last_persist: Mutex::new(UNIX_EPOCH),
            version: AtomicU64::new(0),
        }
    }

    pub fn cache_path(&self) -> &Path {
        &self.path
    }

    /// Current listing generation. Changed scans, invalidation and clear bump
    /// it; an unchanged scan leaves it alone.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    fn bump_version(&self) {
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    pub fn scan(&self, config: &SessionConfig, summary: bool) -> Vec<SessionInfo> {
        self.scan_with_projects(config, summary, &[])
    }

    pub fn scan_with_projects(
        &self,
        config: &SessionConfig,
        summary: bool,
        projects: &[ProjectRef],
    ) -> Vec<SessionInfo> {
        let files = session_files(&config.sessions_dir);
        let cached = self.entries.lock().clone();
        let mut next = HashMap::with_capacity(files.len());
        let mut changed = false;
        let mut todo = Vec::new();

        for path in &files {
            let key = path.to_string_lossy().into_owned();
            let fingerprint = fingerprint(path);
            if let (Some(cached), Some(fingerprint)) = (cached.get(&key), fingerprint) {
                let revision = revision_of(fingerprint);
                let same_file = cached.size == fingerprint.0
                    && cached.mtime_ms == fingerprint.1
                    && cached.revision == revision;
                let reusable = same_file && (summary || cached.detailed);
                if reusable {
                    let mut entry = cached.clone();
                    entry.info.clear_project();
                    next.insert(key, entry);
                    continue;
                }
            }
            todo.push((key, path.clone()));
        }

        for (key, path) in todo {
            let Some(fingerprint) = fingerprint(&path) else {
                continue;
            };
            let info = if summary {
                read_header_only_info(&path)
            } else {
                read_session_info(&path)
            };
            if let Some(mut info) = info {
                info.clear_project();
                let info_changed = cached
                    .get(&key)
                    .map(|entry| entry.info != info)
                    .unwrap_or(true);
                next.insert(
                    key,
                    CachedInfo {
                        size: fingerprint.0,
                        mtime_ms: fingerprint.1,
                        revision: revision_of(fingerprint),
                        detailed: !summary,
                        info,
                    },
                );
                if info_changed {
                    changed = true;
                }
            }
        }

        let live: HashSet<String> = files
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let before = next.len();
        next.retain(|key, _| live.contains(key));
        if before != next.len() {
            changed = true;
        }
        // A deleted file disappears from `next` before the retain above, so
        // compare the keys with the previous cache to bump the version.
        if cached.keys().any(|key| !live.contains(key)) {
            changed = true;
        }
        if next.len() != cached.len()
            || next.keys().any(|key| !cached.contains_key(key))
            || cached.keys().any(|key| !next.contains_key(key))
        {
            changed = true;
        }

        let mut sessions: Vec<SessionInfo> = next
            .values()
            .map(|entry| {
                let mut info = entry.info.clone();
                info.attach_project(projects);
                info
            })
            .collect();
        sessions.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
        *self.entries.lock() = next;
        if changed {
            self.dirty.store(true, Ordering::Relaxed);
            self.bump_version();
        }
        self.maybe_persist();
        sessions
    }

    pub fn invalidate(&self, path: &Path) {
        self.entries
            .lock()
            .remove(path.to_string_lossy().as_ref());
        self.dirty.store(true, Ordering::Relaxed);
        self.bump_version();
        self.maybe_persist();
    }

    pub fn clear(&self) {
        self.entries.lock().clear();
        self.dirty.store(true, Ordering::Relaxed);
        self.bump_version();
        self.maybe_persist();
    }

    /// Force the cache to disk now (used by tests and shutdown paths).
    pub fn flush(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.write_index();
    }

    fn maybe_persist(&self) {
        if !self.dirty.load(Ordering::Relaxed) {
            return;
        }
        let mut last = self.last_persist.lock();
        if last.elapsed().unwrap_or(Duration::MAX) < Duration::from_secs(5) {
            return;
        }
        *last = SystemTime::now();
        drop(last);
        self.write_index();
    }

    fn write_index(&self) {
        let file = IndexFile {
            version: INDEX_VERSION,
            entries: self.entries.lock().clone(),
        };
        if let Ok(bytes) = serde_json::to_vec(&file) {
            let parent = self.path.parent().unwrap_or(Path::new("."));
            let temp = self.path.with_file_name(format!(
                ".{}-{}.tmp",
                self.path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("session-index"),
                uuid::Uuid::new_v4()
            ));
            if std::fs::create_dir_all(parent).is_ok() && std::fs::write(&temp, bytes).is_ok() {
                let _ = std::fs::rename(&temp, &self.path);
                self.dirty.store(false, Ordering::Relaxed);
            }
        }
    }
}

fn load_index(path: &Path) -> HashMap<String, CachedInfo> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(file) = serde_json::from_str::<IndexFile>(&text) else {
        return HashMap::new();
    };
    if file.version != INDEX_VERSION {
        return HashMap::new();
    }
    file.entries
}

pub fn session_files(sessions_dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(projects) = std::fs::read_dir(sessions_dir) else {
        return files;
    };
    for project in projects.flatten() {
        if !project.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(project.path()) else {
            continue;
        };
        for file in entries.flatten() {
            let path = file.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
                files.push(path);
            }
        }
    }
    files
}

fn fingerprint(path: &Path) -> Option<(u64, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    let mtime = metadata.modified().ok()?;
    let mtime_ms = mtime.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
    Some((metadata.len(), mtime_ms))
}

fn revision_of(fingerprint: (u64, u64)) -> String {
    format!("{}:{}", fingerprint.1, fingerprint.0)
}

fn normalize_project_path(path: &str) -> PathBuf {
    let raw = PathBuf::from(path.trim());
    if let Ok(canonical) = std::fs::canonicalize(&raw) {
        return canonical;
    }
    // Lexical normalization for paths that do not exist yet.
    let mut out = PathBuf::new();
    for component in raw.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() && !raw.is_absolute() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        if raw.is_absolute() {
            PathBuf::from("/")
        } else {
            PathBuf::from(".")
        }
    } else {
        out
    }
}

/// Project matching: compare normalized absolute paths (canonical when both
/// exist, lexical otherwise).
pub fn same_project_root(cwd: &str, root_dir: &str) -> bool {
    if cwd.trim().is_empty() || root_dir.trim().is_empty() {
        return false;
    }
    normalize_project_path(cwd) == normalize_project_path(root_dir)
}

#[allow(dead_code)]
fn _keep_format_time() {
    let _ = format_time(SystemTime::UNIX_EPOCH);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::codec::{append_lines, entry_id, read_session};
    use crate::sessions::repo_ops::{create_session_file, create_session_file_with_parent};
    use crate::sessions::{custom, session_file_for_id};
    use serde_json::json;

    fn header_line(path: &Path) -> serde_json::Value {
        let text = std::fs::read_to_string(path).unwrap();
        serde_json::from_str(text.lines().next().unwrap()).unwrap()
    }

    fn append_message(path: &Path, id: &str, parent: Option<&str>, role: &str, text: &str) {
        append_lines(
            path,
            &[json!({
                "type": "message",
                "id": id,
                "parentId": parent,
                "timestamp": "2026-01-01T00:00:01.000Z",
                "message": {"role": role, "content": text, "timestamp": 1},
            })],
        )
        .unwrap();
    }

    #[test]
    fn scan_reuses_cache_bumps_version_and_tracks_add_modify_delete() {
        let temp = tempfile::tempdir().unwrap();
        let config = SessionConfig::from_data_root(temp.path());
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&config, &cwd).unwrap();
        let id = header_line(&path)["id"].as_str().unwrap().to_string();
        append_message(&path, "u1", None, "user", "first");

        let index = SessionIndex::new(&config);
        assert_eq!(index.version(), 0);
        let sessions = index.scan(&config, false);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, id);
        assert_eq!(sessions[0].message_count, 1);
        assert_eq!(sessions[0].first_message, "first");
        assert_eq!(sessions[0].details_pending, None);
        assert_eq!(sessions[0].backend, "quickpi");
        assert_eq!(index.version(), 1);
        assert!(config.session_index_path().exists());

        // Nothing changed: no version bump and cached row reused.
        let sessions = index.scan(&config, false);
        assert_eq!(sessions[0].message_count, 1);
        assert_eq!(index.version(), 1);

        // A new index reads the persisted cache and sees an unchanged file.
        index.flush();
        let reloaded = SessionIndex::new(&config);
        let sessions = reloaded.scan(&config, false);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].message_count, 1);
        assert_eq!(reloaded.version(), 0, "unchanged cache hit should not bump");

        // Modifying the file invalidates the row.
        std::thread::sleep(std::time::Duration::from_millis(15));
        append_message(&path, "a1", Some("u1"), "assistant", "second");
        let sessions = reloaded.scan(&config, false);
        assert_eq!(sessions[0].message_count, 2);
        assert!(reloaded.version() > 0);

        // Deleting the file removes the row and bumps the version.
        let before_delete = reloaded.version();
        std::fs::remove_file(&path).unwrap();
        let sessions = reloaded.scan(&config, false);
        assert!(sessions.is_empty());
        assert!(reloaded.version() > before_delete);

        // invalidate/clear bump versions independently.
        let before_clear = reloaded.version();
        reloaded.clear();
        assert!(reloaded.version() > before_clear);
    }

    #[test]
    fn scan_attaches_projects_and_refreshes_them_even_on_cache_hit() {
        let temp = tempfile::tempdir().unwrap();
        let config = SessionConfig::from_data_root(temp.path());
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&config, &cwd).unwrap();
        append_message(&path, "u1", None, "user", "first");

        let index = SessionIndex::new(&config);
        let projects = vec![ProjectRef {
            id: "prj_1".into(),
            name: "Project A".into(),
            root_dir: cwd.to_string_lossy().into_owned(),
        }];
        let sessions = index.scan_with_projects(&config, false, &projects);
        assert_eq!(sessions[0].project_id.as_deref(), Some("prj_1"));
        assert_eq!(sessions[0].project_name.as_deref(), Some("Project A"));
        assert_eq!(
            sessions[0].project_root.as_deref(),
            Some(cwd.to_string_lossy().as_ref())
        );

        let renamed = vec![ProjectRef {
            id: "prj_2".into(),
            name: "Project B".into(),
            root_dir: format!("{}/.", cwd.to_string_lossy()),
        }];
        let sessions = index.scan_with_projects(&config, false, &renamed);
        assert_eq!(sessions[0].project_id.as_deref(), Some("prj_2"));
        assert_eq!(sessions[0].project_name.as_deref(), Some("Project B"));
        assert_eq!(index.version(), 1, "project refresh does not re-read files");
    }

    #[test]
    fn scan_identifies_subagent_and_fork_relations_and_resolves_paths() {
        let temp = tempfile::tempdir().unwrap();
        let config = SessionConfig::from_data_root(temp.path());
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let parent = create_session_file(&config, &cwd).unwrap();
        let parent_id = header_line(&parent)["id"].as_str().unwrap().to_string();
        append_message(&parent, "u1", None, "user", "task");

        let child = create_session_file_with_parent(&config, &cwd, Some(&parent)).unwrap();
        let child_id = header_line(&child)["id"].as_str().unwrap().to_string();
        custom::append_subagent_status(
            &child,
            &custom::SubagentStatusData::new("running").with_relation(
                Some(parent_id.clone()),
                Some("explore".into()),
                Some("check code".into()),
            ),
        )
        .unwrap();
        let fork_child = create_session_file_with_parent(&config, &cwd, Some(&parent)).unwrap();
        let fork_id = header_line(&fork_child)["id"].as_str().unwrap().to_string();

        let index = SessionIndex::new(&config);
        let sessions = index.scan(&config, false);
        let by_id: HashMap<_, _> = sessions
            .iter()
            .map(|session| (session.id.clone(), session.clone()))
            .collect();
        assert_eq!(by_id[&parent_id].relation, None);
        let child_info = &by_id[&child_id];
        assert_eq!(child_info.parent_session_id.as_deref(), Some(parent_id.as_str()));
        assert_eq!(child_info.subagent_status.as_deref(), Some("interrupted"));
        match child_info.relation.as_ref().unwrap() {
            crate::sessions::SessionRelation::Subagent {
                parent_session_id,
                profile,
                description,
                status,
            } => {
                assert_eq!(parent_session_id, &parent_id);
                assert_eq!(profile, "explore");
                assert_eq!(description, "check code");
                assert_eq!(status, "interrupted");
            }
            other => panic!("expected subagent relation, got {other:?}"),
        }
        match by_id[&fork_id].relation.as_ref().unwrap() {
            crate::sessions::SessionRelation::Fork { origin_session_id } => {
                assert_eq!(origin_session_id.as_deref(), Some(parent_id.as_str()));
            }
            other => panic!("expected fork relation, got {other:?}"),
        }

        // Terminal result overrides stale in-flight status.
        std::thread::sleep(std::time::Duration::from_millis(15));
        custom::append_subagent_result(
            &child,
            &custom::SubagentResultData::completed("done"),
        )
        .unwrap();
        let sessions = index.scan(&config, false);
        let child_info = sessions.iter().find(|s| s.id == child_id).unwrap();
        assert_eq!(child_info.subagent_status.as_deref(), Some("completed"));
        match child_info.relation.as_ref().unwrap() {
            crate::sessions::SessionRelation::Subagent { status, .. } => {
                assert_eq!(status, "completed");
            }
            other => panic!("expected subagent relation, got {other:?}"),
        }

        // Path resolution by id and the repo-aware helpers.
        assert_eq!(
            session_file_for_id(&config.sessions_dir, &parent_id).unwrap(),
            parent
        );
        assert_eq!(read_session(&child).unwrap().id(), child_id);
    }

    #[test]
    fn summary_scan_and_corrupt_cache_are_tolerated() {
        let temp = tempfile::tempdir().unwrap();
        let config = SessionConfig::from_data_root(temp.path());
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&config, &cwd).unwrap();
        append_message(&path, "u1", None, "user", "real title");

        // Corrupt cache file is ignored.
        std::fs::create_dir_all(&config.cache_dir).unwrap();
        std::fs::write(config.session_index_path(), "{bad json").unwrap();
        let index = SessionIndex::new(&config);
        let sessions = index.scan(&config, false);
        assert_eq!(sessions[0].first_message, "real title");

        // A brand-new header-only session reports detailsPending, then updates.
        let fresh = create_session_file(&config, &cwd).unwrap();
        let fresh_id = header_line(&fresh)["id"].as_str().unwrap().to_string();
        let index = SessionIndex::new(&config);
        let sessions = index.scan(&config, true);
        let row = sessions.iter().find(|s| s.id == fresh_id).unwrap();
        assert_eq!(row.details_pending, Some(true));
        std::thread::sleep(std::time::Duration::from_millis(15));
        append_message(&fresh, "u1", None, "user", "now has message");
        let sessions = index.scan(&config, false);
        let row = sessions.iter().find(|s| s.id == fresh_id).unwrap();
        assert_eq!(row.details_pending, None);
        assert_eq!(row.first_message, "now has message");
        let _ = (entry_id, read_session);
    }

    #[test]
    fn repeated_detailed_scan_of_message_less_session_is_stable() {
        let temp = tempfile::tempdir().unwrap();
        let config = SessionConfig::from_data_root(temp.path());
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&config, &cwd).unwrap();
        let id = header_line(&path)["id"].as_str().unwrap().to_string();

        let index = SessionIndex::new(&config);
        let first = index.scan(&config, false);
        let row = first.iter().find(|s| s.id == id).unwrap();
        assert_eq!(row.message_count, 0);
        assert_eq!(row.details_pending, Some(true));
        assert_eq!(index.version(), 1);

        // An unchanged empty session must reuse the detailed row instead of
        // re-bumping the listing version on every scan.
        let second = index.scan(&config, false);
        assert_eq!(second[0].message_count, 0);
        assert_eq!(second[0].details_pending, Some(true));
        assert_eq!(index.version(), 1);
    }
}
