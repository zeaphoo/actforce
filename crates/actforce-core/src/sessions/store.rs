//! pi v3 JSONL backend implementing `quickpi-harness`'s `SessionRepo` and
//! `SessionStorage` traits.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{SecondsFormat, TimeZone, Utc};
use quickpi_agent::message::{AgentMessage, CustomMessage};
use quickpi_harness::error::{SessionError, SessionResult};
use quickpi_harness::session::types::{
    BranchBounds, Entry, EntryBase, EntryQuery, ForkOptions, ForkPosition, IdGenerator,
    LanePointer, LaneRecord, LogItem, LogOptions, OperationStartedRecord, ProvisionedEntry,
    ProvisionedKind, RawEntry, RecordQuery, SessionCreateOptions, SessionMetadata,
    SessionMutation, SessionRepo, SessionStats, SessionStorage,
};
use quickpi_harness::session::{
    Clock, DefaultIdGenerator, InMemorySessionStorage, SessionState, SystemClock,
};
use serde_json::{json, Map, Value};
use tokio::sync::Mutex as AsyncMutex;

use crate::sessions::codec::{
    append_leaf_pointer, append_lines, entry_id, entry_to_v3, ms_to_iso, parse_iso_ms,
    read_header, read_session, v3_to_entry,
};
use crate::sessions::custom::is_tool_selection_type;
use crate::sessions::repo_ops::session_dir_for_cwd;
use crate::sessions::{session_file_for_id, SessionConfig};

/// Repo bound to one workspace directory.
pub struct V3SessionRepo {
    config: SessionConfig,
    cwd: PathBuf,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
}

impl V3SessionRepo {
    pub fn new(config: SessionConfig, cwd: impl Into<PathBuf>) -> Self {
        Self {
            config,
            cwd: cwd.into(),
            clock: Arc::new(SystemClock),
            ids: Arc::new(DefaultIdGenerator::new()),
        }
    }

    pub fn with_clock_and_ids(
        config: SessionConfig,
        cwd: impl Into<PathBuf>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
    ) -> Self {
        Self {
            config,
            cwd: cwd.into(),
            clock,
            ids,
        }
    }

    pub fn config(&self) -> &SessionConfig {
        &self.config
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn open_path(&self, path: PathBuf) -> SessionResult<V3SessionStorage> {
        V3SessionStorage::load(path, Arc::clone(&self.clock), Arc::clone(&self.ids))
    }

    pub async fn open_by_id(&self, id: &str) -> SessionResult<V3SessionStorage> {
        let path = session_file_for_id(&self.config.sessions_dir, id)
            .ok_or_else(|| SessionError::not_found(format!("Session {id} not found")))?;
        self.open_path(path)
    }
}

#[async_trait::async_trait]
impl SessionRepo for V3SessionRepo {
    type Storage = V3SessionStorage;

    async fn create(&self, options: &SessionCreateOptions) -> SessionResult<Self::Storage> {
        let id = options
            .id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| self.ids.next());
        let created_at = self.clock.now_ms();
        let parent_path = options.parent_session_id.as_ref().map(|parent_id| {
            session_file_for_id(&self.config.sessions_dir, parent_id)
                .unwrap_or_else(|| PathBuf::from(parent_id))
        });
        let path = write_header(
            &self.config,
            &self.cwd,
            &id,
            created_at,
            parent_path.as_deref(),
        )
        .map_err(SessionError::storage)?;
        self.open_path(path)
    }

    async fn open(&self, metadata: &SessionMetadata) -> SessionResult<Self::Storage> {
        let path = session_file_for_id(&self.config.sessions_dir, &metadata.id)
            .or_else(|| {
                let candidate = PathBuf::from(&metadata.id);
                candidate.is_file().then_some(candidate)
            })
            .ok_or_else(|| SessionError::not_found(format!("Session {} not found", metadata.id)))?;
        self.open_path(path)
    }

    async fn list(&self) -> SessionResult<Vec<SessionMetadata>> {
        let dir = session_dir_for_cwd(&self.config, &self.cwd);
        let Ok(entries) = fs::read_dir(dir) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            if let Ok(header) = read_header(&path) {
                out.push(SessionMetadata {
                    id: header.id,
                    created_at: parse_iso_ms(&header.timestamp),
                    parent_session_id: header
                        .parent_session
                        .as_deref()
                        .map(resolve_parent_id),
                });
            }
        }
        out.sort_by_key(|metadata| metadata.created_at);
        Ok(out)
    }

    async fn delete(&self, metadata: &SessionMetadata) -> SessionResult<()> {
        let path = session_file_for_id(&self.config.sessions_dir, &metadata.id)
            .ok_or_else(|| SessionError::not_found(format!("Session {} not found", metadata.id)))?;
        fs::remove_file(path).map_err(|error| SessionError::storage(error.to_string()))
    }

    async fn fork(
        &self,
        source: &SessionMetadata,
        options: &SessionCreateOptions,
        fork: &ForkOptions,
    ) -> SessionResult<Self::Storage> {
        let source_path = session_file_for_id(&self.config.sessions_dir, &source.id)
            .ok_or_else(|| SessionError::not_found(format!("Session {} not found", source.id)))?;
        let session =
            read_session(&source_path).map_err(|error| SessionError::storage(error.to_string()))?;
        let entries = match fork {
            ForkOptions::Tree => session.entries.clone(),
            ForkOptions::Branch { entry_id, position } => {
                let target = entry_id.clone().or_else(|| session.leaf_id());
                branch_entries(
                    &session.entries,
                    target.as_deref(),
                    matches!(position, Some(ForkPosition::Before)),
                )
            }
        };
        let id = options
            .id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| self.ids.next());
        let path = write_header(
            &self.config,
            &self.cwd,
            &id,
            self.clock.now_ms(),
            Some(&source_path),
        )
        .map_err(SessionError::storage)?;
        append_lines(&path, &entries).map_err(|error| SessionError::storage(error.to_string()))?;
        self.open_path(path)
    }
}

/// v3-backed `SessionStorage`. Mirrors every committed entry to the JSONL file.
pub struct V3SessionStorage {
    inner: InMemorySessionStorage,
    path: PathBuf,
    ids: Arc<dyn IdGenerator>,
    clock: Arc<dyn Clock>,
    io: AsyncMutex<()>,
}

impl V3SessionStorage {
    fn load(
        path: PathBuf,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
    ) -> SessionResult<Self> {
        let header =
            read_header(&path).map_err(|error| SessionError::storage(error.to_string()))?;
        let session =
            read_session(&path).map_err(|error| SessionError::storage(error.to_string()))?;
        let metadata = SessionMetadata {
            id: header.id.clone(),
            created_at: parse_iso_ms(&header.timestamp),
            parent_session_id: header.parent_session.as_deref().map(resolve_parent_id),
        };
        let mut state = SessionState::new();
        let mut last_entry_id: Option<String> = None;
        for value in &session.entries {
            let seq = state.next_sequence();
            let mut entry = match v3_to_entry(value, seq) {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!(
                        path = %path.display(),
                        %error,
                        "skipping invalid session entry"
                    );
                    continue;
                }
            };
            if state.get_entry(entry.id()).is_some() {
                tracing::warn!(
                    path = %path.display(),
                    id = %entry.id(),
                    "skipping duplicate session entry id"
                );
                continue;
            }
            // pi tolerates orphans; the reducer needs a parent that exists.
            if let Some(parent) = entry.parent_id() {
                if parent == entry.id() || state.get_entry(parent).is_none() {
                    entry.base_mut().parent_id = None;
                }
            }
            let timestamp = entry.base().timestamp;
            let id = entry.id().to_string();
            match state.apply_mutation(SessionMutation::Entry {
                seq,
                timestamp,
                lane: None,
                entry,
            }) {
                Ok(_) => last_entry_id = Some(id),
                Err(error) => {
                    tracing::warn!(
                        path = %path.display(),
                        %error,
                        "skipping invalid session entry mutation"
                    );
                }
            }
        }
        // Honor a persisted leaf pointer (forks/branch navigation); fall back
        // to the last successfully loaded entry.
        let desired_leaf = session
            .leaf_id()
            .filter(|id| state.get_entry(id).is_some())
            .or(last_entry_id);
        // Always create the collapsed `main` lane, even for an empty
        // (header-only) session, so the harness can append the first entry.
        let seq = state.next_sequence();
        state
            .apply_mutation(SessionMutation::Lane {
                seq,
                lane: "main".to_string(),
                leaf_id: desired_leaf,
            })
            .map_err(|error| SessionError::storage(error.to_string()))?;

        let mut name: Option<String> = None;
        let mut labels: Vec<(String, Option<String>)> = Vec::new();
        for value in &session.entries {
            match value.get("type").and_then(Value::as_str) {
                Some("session_info") => {
                    let text = value
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !text.is_empty() {
                        name = Some(text);
                    }
                }
                Some("label") => {
                    if let Some(target) = value.get("targetId").and_then(Value::as_str) {
                        labels.push((
                            target.to_string(),
                            value
                                .get("label")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                        ));
                    }
                }
                _ => {}
            }
        }
        if let Some(name) = name {
            let seq = state.next_sequence();
            state
                .apply_mutation(SessionMutation::FactName {
                    seq,
                    name: Some(name),
                })
                .map_err(|error| SessionError::storage(error.to_string()))?;
        }
        for (target, label) in labels {
            if state.get_entry(&target).is_none() {
                continue;
            }
            let seq = state.next_sequence();
            state
                .apply_mutation(SessionMutation::FactLabel {
                    seq,
                    target_id: target,
                    label,
                })
                .map_err(|error| SessionError::storage(error.to_string()))?;
        }
        let inner =
            InMemorySessionStorage::from_state(metadata, state, Arc::clone(&clock), Arc::clone(&ids));
        Ok(Self {
            inner,
            path,
            ids,
            clock,
            io: AsyncMutex::new(()),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    async fn persist(&self, entry: &Entry) -> Result<(), String> {
        let value = entry_to_v3(entry)?;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || append_lines(&path, &[value]))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())
    }

    async fn append_control(&self, kind: &str, extra: Map<String, Value>) -> Result<(), String> {
        let mut state = self.inner.snapshot_state();
        let parent_id = state
            .require_lane("main")
            .map_err(|error| error.to_string())?;
        let seq = state.next_sequence();
        let id = self.ids.next();
        let timestamp = self.clock.now_ms();
        let mut value = Map::new();
        value.insert("type".into(), Value::String(kind.to_string()));
        value.insert("id".into(), Value::String(id.clone()));
        value.insert("seq".into(), Value::Number(seq.into()));
        value.insert(
            "parentId".into(),
            parent_id.clone().map(Value::String).unwrap_or(Value::Null),
        );
        value.insert("timestamp".into(), Value::Number(timestamp.into()));
        for (key, item) in extra {
            value.insert(key, item);
        }
        let value = Value::Object(value);
        let entry = Entry::Raw(RawEntry {
            base: EntryBase {
                entry_type: kind.to_string(),
                id,
                seq,
                parent_id,
                timestamp,
            },
            value,
        });
        let wire = entry_to_v3(&entry)?;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || append_lines(&path, &[wire]))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        state
            .apply_mutation(SessionMutation::Entry {
                seq,
                timestamp,
                lane: Some("main".to_string()),
                entry,
            })
            .map_err(|error| error.to_string())?;
        self.inner.replace_state(state);
        Ok(())
    }

    /// Append a custom entry (`actforce:*` etc.) through the durable harness
    /// state machine.
    pub async fn append_custom(
        &self,
        custom_type: &str,
        data: Option<Value>,
    ) -> SessionResult<Entry> {
        self.append_entry(
            ProvisionedEntry {
                id: self.ids.next(),
                kind: ProvisionedKind::Custom {
                    custom_type: custom_type.to_string(),
                    data,
                },
            },
            "main",
        )
        .await
    }
}

#[async_trait::async_trait]
impl SessionStorage for V3SessionStorage {
    fn metadata(&self) -> SessionMetadata {
        self.inner.metadata()
    }

    async fn get_lanes(&self) -> SessionResult<Vec<LanePointer>> {
        self.inner.get_lanes().await
    }

    async fn create_lane(&self, lane: &str, at: Option<&str>) -> SessionResult<()> {
        self.inner.create_lane(lane, at).await
    }

    async fn move_lane(&self, lane: &str, to: Option<&str>) -> SessionResult<()> {
        let _guard = self.io.lock().await;
        let before = self.inner.snapshot_state();
        self.inner.move_lane(lane, to).await?;
        if lane == "main" {
            let path = self.path.clone();
            let target = to.map(str::to_owned);
            let persisted = tokio::task::spawn_blocking(move || {
                append_leaf_pointer(&path, target.as_deref())
            })
            .await
            .map_err(|error| SessionError::storage(error.to_string()))?;
            if let Err(error) = persisted {
                self.inner.replace_state(before);
                return Err(SessionError::storage(error.to_string()));
            }
        }
        Ok(())
    }

    async fn append_entry(&self, entry: ProvisionedEntry, lane: &str) -> SessionResult<Entry> {
        let _guard = self.io.lock().await;
        let before = self.inner.snapshot_state();
        let stamped = self.inner.append_entry(entry, lane).await?;
        if let Err(error) = self.persist(&stamped).await {
            self.inner.replace_state(before);
            return Err(SessionError::storage(error));
        }
        Ok(stamped)
    }

    async fn append_record(&self, record: LaneRecord) -> SessionResult<LaneRecord> {
        // v3 has no record lines: keep the live process consistent and let the
        // next load start from the last committed entry.
        self.inner.append_record(record).await
    }

    async fn get_entry(&self, id: &str) -> SessionResult<Option<Entry>> {
        self.inner.get_entry(id).await
    }

    async fn find_entries(&self, query: &EntryQuery) -> SessionResult<Vec<Entry>> {
        self.inner.find_entries(query).await
    }

    async fn find_entries_on_branch(
        &self,
        query: &EntryQuery,
        bounds: &BranchBounds,
        start: &str,
    ) -> SessionResult<Vec<Entry>> {
        self.inner
            .find_entries_on_branch(query, bounds, start)
            .await
    }

    async fn context_on_branch(
        &self,
        bounds: &BranchBounds,
        start: &str,
    ) -> SessionResult<quickpi_harness::session::context::SessionContext> {
        self.inner.context_on_branch(bounds, start).await
    }

    async fn find_records(&self, query: &RecordQuery) -> SessionResult<Vec<LaneRecord>> {
        self.inner.find_records(query).await
    }

    async fn find_open_operations(
        &self,
        lane: &str,
        limit: Option<usize>,
    ) -> SessionResult<Vec<OperationStartedRecord>> {
        self.inner.find_open_operations(lane, limit).await
    }

    async fn get_log(&self, options: &LogOptions) -> SessionResult<Vec<LogItem>> {
        self.inner.get_log(options).await
    }

    async fn get_name(&self) -> SessionResult<Option<String>> {
        self.inner.get_name().await
    }

    async fn set_name(&self, name: Option<&str>) -> SessionResult<()> {
        let _guard = self.io.lock().await;
        let before = self.inner.snapshot_state();
        self.inner.set_name(name).await?;
        let mut extra = Map::new();
        extra.insert(
            "name".into(),
            Value::String(name.unwrap_or("").trim().to_string()),
        );
        if let Err(error) = self.append_control("session_info", extra).await {
            self.inner.replace_state(before);
            return Err(SessionError::storage(error));
        }
        Ok(())
    }

    async fn get_label(&self, id: &str) -> SessionResult<Option<String>> {
        self.inner.get_label(id).await
    }

    async fn set_label(&self, id: &str, label: Option<&str>) -> SessionResult<()> {
        let _guard = self.io.lock().await;
        let before = self.inner.snapshot_state();
        self.inner.set_label(id, label).await?;
        let mut extra = Map::new();
        extra.insert("targetId".into(), Value::String(id.to_string()));
        extra.insert(
            "label".into(),
            label.map_or(Value::Null, |label| Value::String(label.to_string())),
        );
        if let Err(error) = self.append_control("label", extra).await {
            self.inner.replace_state(before);
            return Err(SessionError::storage(error));
        }
        Ok(())
    }

    async fn get_stats(&self) -> SessionResult<SessionStats> {
        self.inner.get_stats().await
    }
}

fn branch_entries(entries: &[Value], leaf: Option<&str>, before: bool) -> Vec<Value> {
    let leaf = leaf
        .map(str::to_owned)
        .or_else(|| entries.last().and_then(entry_id));
    let Some(leaf) = leaf else {
        return Vec::new();
    };
    let by_id: std::collections::HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id, entry))
        })
        .collect();
    let mut path = Vec::new();
    let mut current = Some(leaf.as_str());
    while let Some(id) = current {
        let Some(entry) = by_id.get(id) else { break };
        path.push((*entry).clone());
        current = entry.get("parentId").and_then(Value::as_str);
    }
    path.reverse();
    if before {
        path.pop();
    }
    path
}

fn resolve_parent_id(parent: &str) -> String {
    let path = Path::new(parent);
    if path.is_file() {
        if let Ok(header) = read_header(path) {
            return header.id;
        }
    }
    if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
        if let Some(suffix) = stem.rsplit('_').next() {
            if !suffix.is_empty() {
                return suffix.to_string();
            }
        }
        return stem.to_string();
    }
    parent.to_string()
}

fn write_header(
    config: &SessionConfig,
    cwd: &Path,
    id: &str,
    created_at: i64,
    parent: Option<&Path>,
) -> Result<PathBuf, String> {
    let dir = session_dir_for_cwd(config, cwd);
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let stamp = ms_to_iso(created_at).replace([':', '.'], "-");
    let path = dir.join(format!("{stamp}_{id}.jsonl"));
    let mut header = json!({
        "type": "session",
        "version": 3,
        "id": id,
        "timestamp": ms_to_iso(created_at),
        "cwd": cwd.to_string_lossy(),
    });
    if let Some(parent) = parent {
        header["parentSession"] = Value::String(parent.to_string_lossy().into_owned());
    }
    let mut line = serde_json::to_string(&header).map_err(|error| error.to_string())?;
    line.push('\n');
    fs::write(&path, line).map_err(|error| error.to_string())?;
    Ok(path)
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = is_tool_selection_type;
    let _ = CustomMessage::new(
        "x",
        Vec::new(),
        Value::Null,
        0,
    );
    let _: Option<AgentMessage> = None;
    let _ = Utc.timestamp_millis_opt(0);
    let _ = SecondsFormat::Millis;
    let _ = |_: Option<&str>| Ok::<(), String>(());
    let _ = |_: Option<&str>, _: Option<&str>| Ok::<(), String>(());
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickpi_ai::types::{Api, AssistantMessage, UserMessage};
    use quickpi_harness::session::types::{
        BranchBounds, EntryOrder, EntryQuery, ForkOptions, ForkPosition, MessageEntry,
        SessionCreateOptions,
    };
    use crate::sessions::codec::message_to_v3;

    fn session_config(temp: &tempfile::TempDir) -> (SessionConfig, PathBuf) {
        let config = SessionConfig::from_data_root(temp.path());
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        (config, cwd)
    }

    fn provisioned_user(id: &str, text: &str) -> ProvisionedEntry {
        ProvisionedEntry {
            id: id.into(),
            kind: ProvisionedKind::Message {
                message: AgentMessage::User(UserMessage::new(text, 1000)),
                terminate: None,
            },
        }
    }

    fn provisioned_assistant(id: &str) -> ProvisionedEntry {
        let assistant = AgentMessage::Assistant(Box::new(AssistantMessage::empty(
            Api::Faux,
            "p",
            "m",
            1100,
        )));
        ProvisionedEntry {
            id: id.into(),
            kind: ProvisionedKind::Message {
                message: assistant,
                terminate: None,
            },
        }
    }

    #[tokio::test]
    async fn repo_round_trip_create_append_rename_custom_and_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let (config, cwd) = session_config(&temp);
        let repo = V3SessionRepo::new(config.clone(), &cwd);
        let storage = repo
            .create(&SessionCreateOptions {
                id: Some("sess-1".into()),
                parent_session_id: None,
                metadata: None,
            })
            .await
            .unwrap();
        let filename = storage
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap()
            .to_string();
        assert!(filename.ends_with("_sess-1.jsonl"), "{filename}");

        let stored_user = storage
            .append_entry(provisioned_user("u1", "hello"), "main")
            .await
            .unwrap();
        assert_eq!(stored_user.id(), "u1");
        assert_eq!(stored_user.parent_id(), None);
        let stored_assistant = storage
            .append_entry(provisioned_assistant("a1"), "main")
            .await
            .unwrap();
        assert_eq!(stored_assistant.parent_id(), Some("u1"));
        storage.set_name(Some("My Session")).await.unwrap();
        let custom = storage
            .append_custom(
                "actforce:backend",
                Some(json!({"version": 1, "backend": "quickpi"})),
            )
            .await
            .unwrap();
        let leaf = storage
            .get_lanes()
            .await
            .unwrap()
            .into_iter()
            .find(|lane| lane.lane == "main")
            .unwrap()
            .leaf_id
            .unwrap();
        assert_eq!(leaf, custom.id());
        assert_eq!(storage.get_name().await.unwrap().as_deref(), Some("My Session"));

        let raw = std::fs::read_to_string(storage.path()).unwrap();
        let lines: Vec<Value> = raw
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect();
        assert_eq!(lines[0]["type"], "session");
        assert_eq!(lines[0]["version"], 3);
        assert_eq!(lines[0]["id"], "sess-1");
        assert_eq!(lines[0]["cwd"], Value::String(cwd.to_string_lossy().into_owned()));
        let user_line = lines.iter().find(|line| line["id"] == "u1").unwrap();
        assert_eq!(user_line["type"], "message");
        assert!(user_line["message"].get("kind").is_none());
        assert!(user_line["timestamp"].as_str().unwrap().ends_with('Z'));
        let last = lines.last().unwrap();
        assert_eq!(last["type"], "custom");
        assert_eq!(last["customType"], "actforce:backend");
        assert_eq!(last["parentId"], lines[lines.len() - 2]["id"]);

        let reopened = repo
            .open(&SessionMetadata {
                id: "sess-1".into(),
                created_at: 0,
                parent_session_id: None,
            })
            .await
            .unwrap();
        assert_eq!(
            reopened.get_name().await.unwrap().as_deref(),
            Some("My Session")
        );
        let loaded_user = reopened.get_entry("u1").await.unwrap().unwrap();
        assert_eq!(
            loaded_user,
            Entry::Message(MessageEntry {
                base: EntryBase {
                    entry_type: "message".into(),
                    id: "u1".into(),
                    seq: 1,
                    parent_id: None,
                    timestamp: stored_user.base().timestamp,
                },
                message: AgentMessage::User(UserMessage::new("hello", 1000)),
                terminate: None,
            })
        );
        assert!(matches!(
            reopened.get_entry(custom.id()).await.unwrap(),
            Some(Entry::Custom(_))
        ));
        assert_eq!(
            reopened
                .get_lanes()
                .await
                .unwrap()
                .into_iter()
                .find(|lane| lane.lane == "main")
                .unwrap()
                .leaf_id
                .as_deref(),
            Some(custom.id())
        );
        // List returns the session for this cwd.
        let listed = repo.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "sess-1");
    }

    #[tokio::test]
    async fn empty_session_opens_and_accepts_first_append_and_corrupt_lines_are_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let (config, cwd) = session_config(&temp);
        let repo = V3SessionRepo::new(config.clone(), &cwd);
        let storage = repo
            .create(&SessionCreateOptions {
                id: Some("empty-1".into()),
                parent_session_id: None,
                metadata: None,
            })
            .await
            .unwrap();
        storage
            .append_entry(provisioned_user("u1", "first"), "main")
            .await
            .unwrap();

        // Append a corrupt line to the file; reopening skips it.
        {
            use std::io::Write;
            let mut file = fs::OpenOptions::new()
                .append(true)
                .open(storage.path())
                .unwrap();
            writeln!(file, "{{\"type\":\"custom\", broken").unwrap();
        }
        let reopened = repo.open_by_id("empty-1").await.unwrap();
        assert!(reopened.get_entry("u1").await.unwrap().is_some());
        reopened
            .append_entry(provisioned_assistant("a1"), "main")
            .await
            .unwrap();
        let session = read_session(reopened.path()).unwrap();
        let ids: Vec<&str> = session
            .entries
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["u1", "a1"]);
    }

    #[tokio::test]
    async fn active_tools_fork_and_branch_queries_use_v3_file() {
        let temp = tempfile::tempdir().unwrap();
        let (config, cwd) = session_config(&temp);
        let repo = V3SessionRepo::new(config.clone(), &cwd);
        let storage = repo
            .create(&SessionCreateOptions {
                id: Some("sess-fork".into()),
                parent_session_id: None,
                metadata: None,
            })
            .await
            .unwrap();
        storage
            .append_entry(provisioned_user("u1", "hello"), "main")
            .await
            .unwrap();
        storage
            .append_entry(provisioned_assistant("a1"), "main")
            .await
            .unwrap();
        let tools = storage
            .append_entry(
                ProvisionedEntry {
                    id: "tools".into(),
                    kind: ProvisionedKind::ActiveTools {
                        active_tool_names: vec!["read".into(), "ls".into()],
                    },
                },
                "main",
            )
            .await
            .unwrap();
        assert_eq!(tools.entry_type(), "active_tools_change");
        let reopened = repo.open_by_id("sess-fork").await.unwrap();
        let loaded_tools = reopened.get_entry("tools").await.unwrap().unwrap();
        assert!(matches!(
            loaded_tools,
            Entry::ActiveTools(ref entry)
                if entry.active_tool_names == vec!["read".to_string(), "ls".to_string()]
        ));

        let metadata = reopened.metadata();
        let forked = repo
            .fork(
                &metadata,
                &SessionCreateOptions {
                    id: Some("sess-fork-child".into()),
                    parent_session_id: None,
                    metadata: None,
                },
                &ForkOptions::Branch {
                    entry_id: Some("u1".into()),
                    position: Some(ForkPosition::At),
                },
            )
            .await
            .unwrap();
        let fork_header = read_header(forked.path()).unwrap();
        assert_eq!(
            fork_header.parent_session.as_deref(),
            Some(storage.path().to_string_lossy().as_ref())
        );
        let branch = forked
            .find_entries_on_branch(
                &EntryQuery {
                    order: Some(EntryOrder::OldestFirst),
                    ..Default::default()
                },
                &BranchBounds::default(),
                "u1",
            )
            .await
            .unwrap();
        assert_eq!(branch.len(), 1);
        assert_eq!(branch[0].id(), "u1");

        // Verify raw JSON user message matches the v3 codec shape.
        let user = AgentMessage::User(UserMessage::new("hello", 1000));
        let session = read_session(storage.path()).unwrap();
        assert_eq!(
            session.entries[0]["message"],
            message_to_v3(&user)
        );
    }
}
