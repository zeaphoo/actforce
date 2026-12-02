//! Events surfaced by the QuickPI runtime, shaped for ActForce's chat UI.
//!
//! The vendored engine emits fine-grained `AgentEvent`s. `actforce-core`
//! translates these into `agent_core::ChatEvent` (`token` / `step_status` /
//! `done` / `error`), which is what the websocket already speaks, so the
//! frontend needs no new protocol.

use serde_json::Value;

#[derive(Debug, Clone)]
pub enum QuickPiEvent {
    /// Streaming text delta of the assistant answer.
    Token { text: String },
    /// Tool / run progress, rendered as a step status chip.
    Step(QuickPiStep),
    /// Files produced by the run.
    Attachments { attachments: Vec<Value> },
    /// Run finished (also emitted after abort/failure).
    Done {
        content: String,
        elapsed_seconds: f64,
        elapsed_display: String,
        completed_at: String,
    },
    /// Run failed. A `Done` event follows so the UI never stays "running".
    Error { message: String },
}

#[derive(Debug, Clone)]
pub struct QuickPiStep {
    pub id: String,
    /// `progress` | `info` | `success` | `warning` | `error`
    pub status_type: String,
    pub content: String,
    pub progress: Option<u8>,
    pub visible: Option<bool>,
    pub auto_hide: Option<bool>,
}

impl QuickPiStep {
    pub fn new(
        id: impl Into<String>,
        status_type: impl Into<String>,
        content: impl Into<String>,
        progress: Option<u8>,
    ) -> Self {
        Self {
            id: id.into(),
            status_type: status_type.into(),
            content: content.into(),
            progress,
            visible: None,
            auto_hide: None,
        }
    }

    pub fn auto_hide(mut self) -> Self {
        self.auto_hide = Some(true);
        self
    }
}

/// `12.5s` / `2m 30s` / `1h 5m 12s`.
pub fn format_duration(seconds: f64) -> String {
    if seconds < 60.0 {
        format!("{seconds:.1}s")
    } else if seconds < 3600.0 {
        let minutes = seconds as u64 / 60;
        let secs = seconds as u64 % 60;
        format!("{minutes}m {secs}s")
    } else {
        let hours = seconds as u64 / 3600;
        let minutes = (seconds as u64 % 3600) / 60;
        let secs = seconds as u64 % 60;
        format!("{hours}h {minutes}m {secs}s")
    }
}
