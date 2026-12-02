//! ActForce adapter for the vendored QuickPI agent engine.
//!
//! The upstream engine lives in `quickpi-ai` / `quickpi-agent` /
//! `quickpi-tools` / `quickpi-harness` (see `NOTICE` next to this file). This
//! crate is the **only** place that knows ActForce specifics:
//!
//! * [`paths`] — data layout under `$ACTFORCE_DATA_ROOT/agent`, never `~/.pi`;
//! * [`env`] — an `ExecutionEnv` confined to ActForce roots;
//! * [`guard`] — a conservative host-destruction deny list for `bash`;
//! * [`provider`] — one OpenAI-compatible model built from `LLM_*`;
//! * [`prompt`] — the ActForce system prompt;
//! * [`runtime`] — `AgentHarness` lifecycle and event streaming;
//! * [`events`] — UI-shaped events (`token` / step / `done`).

pub mod env;
pub mod events;
pub mod guard;
pub mod paths;
pub mod prompt;
pub mod provider;
pub mod runtime;
pub mod tools;

pub use env::{AllowedEnv, AllowedRoots};
pub use events::{format_duration, QuickPiEvent, QuickPiStep};
pub use paths::AgentPaths;
pub use prompt::PromptInput;
pub use provider::ModelConfig;
pub use runtime::{HistoryMessage, QuickPiRuntime, QuickPiRuntimeConfig};
