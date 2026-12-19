//! QuickPI runtime management for the ActForce chat layer.
//!
//! One [`QuickPiSession`] per conversation, created lazily and hydrated from
//! SQLite history. The manager mirrors the responsibilities of
//! `agent_core::ChatLoopManager`: loop reuse, an idle TTL janitor, an in-flight
//! counter, and an event buffer for websocket reconnects.
//!
//! State stays **inside the ActForce data root** (`<data_root>/agent`); see
//! `quickpi::paths` for the isolation rules.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_core::{ChatEvent, StepStatusInfo};
use quickpi::{HistoryMessage, ModelConfig, QuickPiEvent, QuickPiRuntime, QuickPiRuntimeConfig};
use tokio::sync::RwLock;
use tracing::{info, warn};

/// Idle sessions are dropped after this long.
const IDLE_TTL: Duration = Duration::from_secs(30 * 60);
/// Janitor sweep interval.
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

pub struct QuickPiSession {
    pub runtime: Arc<QuickPiRuntime>,
    /// Fingerprint of the provider/model configuration used to build this
    /// session. A change means the cached harness must be rebuilt.
    model_fingerprint: String,
    /// Events of the active/last run, replayed by `sync`.
    pub buffer: RwLock<Vec<ChatEvent>>,
    pub streaming_message_id: RwLock<Option<String>>,
    pub started_at: RwLock<Option<i64>>,
    last_used: RwLock<Instant>,
    in_flight: RwLock<usize>,
}

impl QuickPiSession {
    fn new(runtime: Arc<QuickPiRuntime>, model_fingerprint: String) -> Self {
        Self {
            runtime,
            model_fingerprint,
            buffer: RwLock::new(Vec::new()),
            streaming_message_id: RwLock::new(None),
            started_at: RwLock::new(None),
            last_used: RwLock::new(Instant::now()),
            in_flight: RwLock::new(0),
        }
    }

    pub async fn touch(&self) {
        *self.last_used.write().await = Instant::now();
    }

    pub async fn mark_in_flight(&self, delta: isize) {
        let mut in_flight = self.in_flight.write().await;
        *in_flight = (*in_flight as isize + delta).max(0) as usize;
        drop(in_flight);
        self.touch().await;
    }

    pub async fn in_flight(&self) -> usize {
        *self.in_flight.read().await
    }

    pub fn is_running(&self) -> bool {
        self.runtime.is_running()
    }
}

pub struct QuickPiManager {
    sessions: Arc<RwLock<HashMap<String, Arc<QuickPiSession>>>>,
    config: QuickPiRuntimeConfig,
}

impl QuickPiManager {
    /// `allowed_roots` are extra directories the tools may touch (ActForce chat
    /// files and disks). The conversation workspace and agent dir are added by
    /// the runtime itself.
    pub fn new(data_root: PathBuf, allowed_roots: Vec<PathBuf>) -> Self {
        let config = QuickPiRuntimeConfig::from_env(data_root, allowed_roots);
        if let Err(error) = config.paths.ensure_dirs() {
            warn!(target: "quickpi", "failed to create agent dirs: {error}");
        }
        info!(
            target: "quickpi",
            agent_dir = %config.paths.agent_dir.display(),
            "QuickPI manager ready"
        );

        let sessions: Arc<RwLock<HashMap<String, Arc<QuickPiSession>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let janitor_sessions = sessions.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(SWEEP_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let now = Instant::now();
                let mut guard = janitor_sessions.write().await;
                let mut expired = Vec::new();
                for (key, session) in guard.iter() {
                    if session.is_running() || session.in_flight().await > 0 {
                        continue;
                    }
                    if now.duration_since(*session.last_used.read().await) > IDLE_TTL {
                        expired.push(key.clone());
                    }
                }
                for key in expired {
                    if let Some(session) = guard.remove(&key) {
                        session.runtime.close().await;
                        info!(target: "quickpi", conversation = %key, "recycled idle QuickPI session");
                    }
                }
            }
        });

        Self { sessions, config }
    }

    pub fn config(&self) -> &QuickPiRuntimeConfig {
        &self.config
    }

    pub async fn get(&self, conversation_id: &str) -> Option<Arc<QuickPiSession>> {
        self.sessions.read().await.get(conversation_id).cloned()
    }

    pub async fn is_running(&self, conversation_id: &str) -> bool {
        self.sessions
            .read()
            .await
            .get(conversation_id)
            .map(|session| session.is_running())
            .unwrap_or(false)
    }

    /// 正在跑（含请求在飞）的会话 id，桌面壳退出前查询。
    pub async fn running_ids(&self) -> Vec<String> {
        let sessions: Vec<(String, Arc<QuickPiSession>)> = self
            .sessions
            .read()
            .await
            .iter()
            .map(|(id, session)| (id.clone(), Arc::clone(session)))
            .collect();
        let mut ids = Vec::new();
        for (id, session) in sessions {
            if session.is_running() || session.in_flight().await > 0 {
                ids.push(id);
            }
        }
        ids
    }

    /// Get the conversation's session, creating and hydrating it if needed.
    ///
    /// `model` overrides the process-level fallback for this conversation.
    /// `fingerprint` identifies the resolved provider/model configuration;
    /// `workspace` is the effective tool cwd (project root or default project
    /// root). When fingerprint or workspace changes the cached harness is
    /// dropped and the transcript is rehydrated from SQLite.
    pub async fn get_or_create(
        &self,
        conversation_id: &str,
        history: &[HistoryMessage],
        model: Option<ModelConfig>,
        fingerprint: Option<String>,
        workspace: PathBuf,
    ) -> anyhow::Result<Arc<QuickPiSession>> {
        let workspace_key = workspace.to_string_lossy().into_owned();
        let fingerprint = format!("{}|workspace={}", fingerprint.unwrap_or_default(), workspace_key);
        if let Some(session) = self.get(conversation_id).await {
            if session.model_fingerprint == fingerprint {
                session.touch().await;
                return Ok(session);
            }
            if session.is_running() || session.in_flight().await > 0 {
                anyhow::bail!("conversation is running; project/model cannot change yet");
            }
            self.remove(conversation_id).await;
        }

        let mut config = self.config.clone();
        if let Some(model) = model {
            config.model = model;
        }
        config.workspace_override = Some(workspace);
        let runtime = QuickPiRuntime::create(conversation_id, config, history).await?;
        let session = Arc::new(QuickPiSession::new(runtime, fingerprint));
        let mut guard = self.sessions.write().await;
        // Another task may have created it while we were awaiting.
        if let Some(existing) = guard.get(conversation_id) {
            return Ok(existing.clone());
        }
        guard.insert(conversation_id.to_string(), session.clone());
        Ok(session)
    }

    /// Drop a conversation's session (e.g. conversation deleted).
    pub async fn remove(&self, conversation_id: &str) {
        if let Some(session) = self.sessions.write().await.remove(conversation_id) {
            session.runtime.close().await;
        }
    }
}

/// Translate the engine's UI-shaped events into the protocol the websocket and
/// the frontend already speak.
pub fn to_chat_event(event: QuickPiEvent) -> ChatEvent {
    match event {
        QuickPiEvent::Token { text } => ChatEvent::Token { text },
        QuickPiEvent::Step(step) => ChatEvent::StepStatus {
            status: StepStatusInfo {
                id: step.id,
                status_type: step.status_type,
                content: step.content,
                progress: step.progress,
                visible: step.visible,
                auto_hide: step.auto_hide,
            },
        },
        QuickPiEvent::Attachments { attachments } => ChatEvent::Attachments { attachments },
        QuickPiEvent::Done {
            content,
            elapsed_seconds,
            elapsed_display,
            completed_at,
        } => ChatEvent::Done {
            content,
            elapsed_seconds,
            elapsed_display,
            completed_at,
        },
        QuickPiEvent::Error { message } => ChatEvent::Error { message },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickpi::QuickPiStep;

    #[test]
    fn events_map_to_the_chat_protocol() {
        let event = to_chat_event(QuickPiEvent::Token {
            text: "hi".into(),
        });
        assert!(matches!(event, ChatEvent::Token { text } if text == "hi"));

        let event = to_chat_event(QuickPiEvent::Step(QuickPiStep::new(
            "tool_1", "success", "工具 bash 完成", Some(100),
        )));
        match event {
            ChatEvent::StepStatus { status } => {
                assert_eq!(status.id, "tool_1");
                assert_eq!(status.status_type, "success");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
