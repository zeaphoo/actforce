//! Shared state and small helpers for the single-user chat/session API.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::agent_runtime::AgentRegistry;
use crate::checkpoints::CheckpointManager;
use crate::database::DbPool;
use crate::session_ui_state::SessionUiStateStore;
use crate::sessions::{SessionConfig, SessionIndex};
use crate::stream::StreamHub;
use crate::llm_oauth::OAuthFlowState;

#[derive(Clone)]
pub struct ChatApiState {
    pub db_pool: DbPool,
    pub registry: Arc<AgentRegistry>,
    pub session_config: SessionConfig,
    pub index: Arc<SessionIndex>,
    pub checkpoints: Arc<CheckpointManager>,
    pub artifacts_cache: Arc<Mutex<HashMap<String, (String, Value)>>>,
    pub hub: Arc<StreamHub>,
    pub oauth: Arc<OAuthFlowState>,
    pub ui_state: Arc<SessionUiStateStore>,
}

impl ChatApiState {
    /// Shared session-status fields returned by `/api/sessions`,
    /// `/api/agent/running` and pushed on the `sessions:status` stream. Keeping
    /// one builder guarantees the three snapshots always agree.
    pub fn sessions_status_payload(&self) -> Value {
        json!({
            "sessionListVersion": self.index.version(),
            "runningSessionIds": self.registry.running_ids(),
            // ActForce has no extension UI yet, so nothing can be awaiting input.
            "awaitingInputSessionIds": [],
            "completionNotificationSuppressedSessionIds": [],
            "subagentsActiveSessionIds": self.registry.subagents_active_ids(),
            "sessionUiStateRevision": self.ui_state.revision(),
        })
    }

    pub fn new(db_pool: DbPool, session_config: SessionConfig, registry: Arc<AgentRegistry>) -> Self {
        let index = Arc::new(SessionIndex::new(&session_config));
        let ui_state = Arc::new(SessionUiStateStore::from_config(&session_config));
        let hub = Arc::new(StreamHub::new());
        hub.spawn_reaper();
        let oauth = Arc::new(OAuthFlowState::new(db_pool.clone(), hub.clone()));
        Self {
            db_pool,
            registry,
            session_config,
            index,
            checkpoints: crate::checkpoints::shared_manager(),
            artifacts_cache: Arc::new(Mutex::new(HashMap::new())),
            hub,
            oauth,
            ui_state,
        }
    }
}

pub fn error_response(
    status: axum::http::StatusCode,
    code: &str,
    message: impl Into<String>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        status,
        axum::Json(serde_json::json!({
            "code": code,
            "message": message.into(),
        })),
    )
        .into_response()
}

pub fn runtime_error_response(error: crate::agent_runtime::RuntimeError) -> axum::response::Response {
    let status = axum::http::StatusCode::from_u16(error.status)
        .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    error_response(status, error.code, error.message)
}
