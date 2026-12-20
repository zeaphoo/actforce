//! Shared state and small helpers for the single-user chat/session API.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::Value;

use crate::agent_runtime::AgentRegistry;
use crate::checkpoints::CheckpointManager;
use crate::database::DbPool;
use crate::sessions::{SessionConfig, SessionIndex};
use crate::stream::StreamHub;

#[derive(Clone)]
pub struct ChatApiState {
    pub db_pool: DbPool,
    pub registry: Arc<AgentRegistry>,
    pub session_config: SessionConfig,
    pub index: Arc<SessionIndex>,
    pub checkpoints: Arc<CheckpointManager>,
    pub artifacts_cache: Arc<Mutex<HashMap<String, (String, Value)>>>,
    pub hub: Arc<StreamHub>,
}

impl ChatApiState {
    pub fn new(db_pool: DbPool, session_config: SessionConfig, registry: Arc<AgentRegistry>) -> Self {
        let index = Arc::new(SessionIndex::new(&session_config));
        Self {
            db_pool,
            registry,
            session_config,
            index,
            checkpoints: crate::checkpoints::shared_manager(),
            artifacts_cache: Arc::new(Mutex::new(HashMap::new())),
            hub: Arc::new(StreamHub::new()),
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
