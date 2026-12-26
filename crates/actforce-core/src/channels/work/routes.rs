//! Work-channel state/control endpoints:
//!
//! * `GET    /api/channels/{id}/work`          — projected snapshot (participants)
//! * `PATCH  /api/channels/{id}/work`          — update goal/rules (owner/admin)
//! * `POST   /api/channels/{id}/work/start`    — active (owner/admin)
//! * `POST   /api/channels/{id}/work/pause`    — paused (owner/admin)
//! * `POST   /api/channels/{id}/work/resume`   — active (owner/admin)
//! * `POST   /api/channels/{id}/work/stop`     — stopped (owner/admin)

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use serde_json::Value;

use crate::autonomy::{
    AutonomyController, AutonomyControllerError, AutonomyError, AutonomyPatch, AutonomyState,
    AutonomyStatus,
};
use crate::channels::error::ChannelsError;
use crate::channels::models::{Channel, ChannelKind};
use crate::channels::routes::{require_owner_or_admin, resolve_identity, visible_channel};
use crate::channels::work::state::{build_snapshot_with_current, WorkSnapshot};
use crate::channels::work::{resolve_bound_agent, WorkBindingError};
use crate::channels::ChannelsState;

const MAX_WORK_RULES: usize = 100;
const MAX_WORK_RULE_CHARS: usize = 2000;

struct WorkContext {
    channel: Channel,
    controller: Arc<AutonomyController>,
    bound: AutonomyState,
}

fn ensure_work_channel(channel: &Channel) -> Result<(), ChannelsError> {
    if channel.kind != ChannelKind::Work {
        return Err(ChannelsError::bad_request(
            "not_work_channel",
            "work endpoints are only supported on work channels",
        ));
    }
    Ok(())
}

fn binding_error(error: WorkBindingError) -> ChannelsError {
    match &error {
        WorkBindingError::Missing { .. } => {
            ChannelsError::conflict("work_binding_missing", error.to_string())
        }
        WorkBindingError::Multiple { .. } => {
            ChannelsError::conflict("work_binding_conflict", error.to_string())
        }
        WorkBindingError::Store(_) => {
            ChannelsError::unavailable("autonomy_store_error", error.to_string())
        }
    }
}

fn controller_error(error: AutonomyControllerError) -> ChannelsError {
    let message = error.to_string();
    match error {
        AutonomyControllerError::State(AutonomyError::RevisionConflict { .. }) => {
            ChannelsError::conflict("revision_conflict", message)
        }
        AutonomyControllerError::State(AutonomyError::NotFound(_)) => {
            ChannelsError::conflict("work_binding_missing", message)
        }
        _ => ChannelsError::internal(message),
    }
}

fn autonomy_controller(state: &ChannelsState) -> Result<Arc<AutonomyController>, ChannelsError> {
    state.autonomy.as_ref().cloned().ok_or_else(|| {
        ChannelsError::unavailable(
            "work_unavailable",
            "autonomy controller is not configured for work channels",
        )
    })
}

async fn load_context(
    state: &ChannelsState,
    headers: &HeaderMap,
    channel_id: &str,
    require_control: bool,
) -> Result<WorkContext, ChannelsError> {
    let identity = resolve_identity(&state.pool, headers).await?;
    let channel = visible_channel(state, &identity, channel_id).await?;
    ensure_work_channel(&channel)?;
    if require_control {
        require_owner_or_admin(&channel, &identity)?;
    }
    let controller = autonomy_controller(state)?;
    let bound = resolve_bound_agent(&controller, channel_id).map_err(binding_error)?;
    Ok(WorkContext {
        channel,
        controller,
        bound,
    })
}

async fn publish_latest(
    state: &ChannelsState,
    controller: &AutonomyController,
    fallback: AutonomyState,
) -> AutonomyState {
    let latest = controller.state(&fallback.agent_id).unwrap_or(fallback);
    if let Err(error) = state.work_events.publish_state(&latest).await {
        tracing::warn!(
            channel_id = latest.channel_id.as_deref().unwrap_or(""),
            agent_id = %latest.agent_id,
            revision = latest.revision,
            status = latest.status.as_str(),
            event_type = crate::channels::work::state::WORK_STATE_UPDATE_EVENT,
            error = %error,
            "failed to publish work.state.update event"
        );
    }
    latest
}

/// `GET /api/channels/{id}/work` — snapshot projected from AutonomyState.
pub async fn get_snapshot(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<WorkSnapshot>, ChannelsError> {
    let ctx = load_context(&state, &headers, &channel_id, false).await?;
    Ok(Json(
        build_snapshot_with_current(&state.pool, &ctx.channel, &ctx.bound).await?,
    ))
}

struct ParsedWorkPatch {
    /// Outer presence distinguishes "field omitted" from "clear goal".
    goal: Option<Option<String>>,
    rules: Option<Vec<String>>,
    revision: Option<u64>,
}

fn invalid_patch(message: impl Into<String>) -> ChannelsError {
    ChannelsError::bad_request("invalid_work_patch", message)
}

fn parse_work_patch(body: &Value) -> Result<ParsedWorkPatch, ChannelsError> {
    let Some(object) = body.as_object() else {
        return Err(invalid_patch("request body must be a JSON object"));
    };
    let mut goal: Option<Option<String>> = None;
    let mut rules: Option<Vec<String>> = None;
    let mut revision: Option<u64> = None;

    for (key, value) in object {
        match key.as_str() {
            "goal" => match value {
                Value::Null => goal = Some(None),
                Value::String(text) => {
                    let trimmed = text.trim();
                    goal = if trimmed.is_empty() {
                        Some(None)
                    } else {
                        Some(Some(trimmed.to_string()))
                    };
                }
                _ => {
                    return Err(invalid_patch("goal must be a string or null"));
                }
            },
            "rules" => {
                let Some(items) = value.as_array() else {
                    return Err(invalid_patch("rules must be an array of strings"));
                };
                if items.len() > MAX_WORK_RULES {
                    return Err(invalid_patch(format!(
                        "rules must contain at most {MAX_WORK_RULES} entries"
                    )));
                }
                let mut parsed = Vec::with_capacity(items.len());
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err(invalid_patch("rules must be an array of strings"));
                    };
                    if text.chars().count() > MAX_WORK_RULE_CHARS {
                        return Err(invalid_patch(format!(
                            "each rule must be <= {MAX_WORK_RULE_CHARS} characters"
                        )));
                    }
                    parsed.push(text.to_string());
                }
                rules = Some(parsed);
            }
            "revision" => {
                let Some(value) = value.as_u64() else {
                    return Err(invalid_patch("revision must be a non-negative integer"));
                };
                revision = Some(value);
            }
            other => {
                return Err(invalid_patch(format!("unknown field: {other}")));
            }
        }
    }

    if goal.is_none() && rules.is_none() {
        return Err(invalid_patch(
            "at least one of goal or rules must be provided",
        ));
    }

    Ok(ParsedWorkPatch {
        goal,
        rules,
        revision,
    })
}

/// `PATCH /api/channels/{id}/work` — modify goal/rules with optional
/// optimistic revision check, wake thinking, publish state event.
pub async fn patch_work(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<WorkSnapshot>, ChannelsError> {
    let ctx = load_context(&state, &headers, &channel_id, true).await?;
    let parsed = parse_work_patch(&body)?;

    let goal_changed = parsed.goal.is_some();
    let rule_count = parsed.rules.as_ref().map(Vec::len);
    let mut patch = AutonomyPatch::new();
    if let Some(goal) = parsed.goal {
        patch = patch.goal(goal.unwrap_or_default());
    }
    if let Some(rules) = parsed.rules {
        patch = patch.rules(rules);
    }

    let updated = ctx
        .controller
        .apply_requirements_update(&ctx.bound.agent_id, patch, parsed.revision)
        .map_err(controller_error)?;
    let latest = publish_latest(&state, &ctx.controller, updated).await;
    tracing::info!(
        channel_id = %ctx.channel.id,
        agent_id = %ctx.bound.agent_id,
        revision = latest.revision,
        status = latest.status.as_str(),
        goal_changed,
        rules_changed = rule_count.is_some(),
        rules_count = rule_count.unwrap_or(0),
        event_type = "work.requirements.updated",
        "work channel requirements updated"
    );
    Ok(Json(
        build_snapshot_with_current(&state.pool, &ctx.channel, &latest).await?,
    ))
}

#[derive(Debug, Clone, Copy)]
enum ControlAction {
    Start,
    Pause,
    Resume,
    Stop,
}

impl ControlAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Stop => "stop",
        }
    }
}

async fn apply_control(
    state: &ChannelsState,
    headers: &HeaderMap,
    channel_id: &str,
    action: ControlAction,
) -> Result<Json<WorkSnapshot>, ChannelsError> {
    let ctx = load_context(state, headers, channel_id, true).await?;
    let agent_id = ctx.bound.agent_id.clone();
    let previous_status = ctx.bound.status.as_str();
    let current = ctx.bound;

    let result = match action {
        ControlAction::Start => {
            let goal_empty = current.goal.trim().is_empty();
            if current.status == AutonomyStatus::Active {
                let needs_schedule = !goal_empty && current.next_think_at.is_none();
                let needs_stale_clear = goal_empty && current.next_think_at.is_some();
                if needs_schedule || needs_stale_clear {
                    ctx.controller
                        .resume_agent(&agent_id)
                        .await
                        .map_err(controller_error)?
                } else {
                    current
                }
            } else {
                ctx.controller
                    .resume_agent(&agent_id)
                    .await
                    .map_err(controller_error)?
            }
        }
        ControlAction::Pause => match current.status {
            AutonomyStatus::Stopped => {
                return Err(ChannelsError::conflict(
                    "invalid_state_transition",
                    "cannot pause a stopped work agent",
                ));
            }
            AutonomyStatus::Paused => current,
            AutonomyStatus::Active => ctx
                .controller
                .pause_agent(&agent_id)
                .await
                .map_err(controller_error)?,
        },
        ControlAction::Resume => {
            if current.status == AutonomyStatus::Active {
                let goal_empty = current.goal.trim().is_empty();
                if goal_empty && current.next_think_at.is_some() {
                    ctx.controller
                        .resume_agent(&agent_id)
                        .await
                        .map_err(controller_error)?
                } else {
                    current
                }
            } else {
                ctx.controller
                    .resume_agent(&agent_id)
                    .await
                    .map_err(controller_error)?
            }
        }
        ControlAction::Stop => {
            let execution_active = matches!(
                current.execution.status,
                crate::autonomy::ExecutionStatus::Running
                    | crate::autonomy::ExecutionStatus::Pending
            ) || ctx
                .controller
                .is_role_running(&agent_id, crate::autonomy::AutonomyRole::Execution);
            if current.status == AutonomyStatus::Stopped && !execution_active {
                current
            } else {
                ctx.controller
                    .stop_agent(&agent_id, true)
                    .await
                    .map_err(controller_error)?
            }
        }
    };

    let latest = publish_latest(state, &ctx.controller, result).await;
    tracing::info!(
        channel_id = %ctx.channel.id,
        agent_id = %agent_id,
        action = action.as_str(),
        previous_status,
        status = latest.status.as_str(),
        revision = latest.revision,
        next_think_at = latest.next_think_at.as_deref().unwrap_or(""),
        event_type = "work.control",
        "work channel control applied"
    );
    Ok(Json(
        build_snapshot_with_current(&state.pool, &ctx.channel, &latest).await?,
    ))
}

/// `GET /api/channels/{id}/work/threads/{thread_id}/session` — read the
/// execution session slice (`entry_start..entry_end`) for one run record.
pub async fn execution_session(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path((channel_id, thread_id)): Path<(String, String)>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &channel_id).await?;
    ensure_work_channel(&channel)?;
    let thread = crate::channels::threads::get_thread(&state.pool, &thread_id)
        .await?
        .ok_or(ChannelsError::NotFound("thread"))?;
    if thread.channel_id != channel.id {
        return Err(ChannelsError::NotFound("thread"));
    }
    let meta = thread
        .settings
        .get(crate::channels::work::records::WORK_EXECUTION_SETTINGS_KEY)
        .and_then(Value::as_object)
        .ok_or(ChannelsError::NotFound("thread"))?;
    let session_id = meta
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            ChannelsError::not_found_code(
                "execution_session_not_found",
                "execution session is unavailable",
            )
        })?;
    let run_id = meta
        .get("run_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let status = meta
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let entry_start = meta
        .get("entry_start")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let entry_end = meta
        .get("entry_end")
        .and_then(Value::as_u64)
        .map(|value| value as usize);
    let running = status == crate::channels::work::records::WORK_EXECUTION_RUNNING;

    let controller = autonomy_controller(&state)?;
    let session_path = crate::sessions::resolve_session_path(
        &controller.registry().session_config,
        &session_id,
    )
    .ok_or_else(|| {
        ChannelsError::not_found_code(
            "execution_session_not_found",
            "execution session is unavailable",
        )
    })?;
    let session = crate::sessions::read_session(&session_path).map_err(|_| {
        ChannelsError::not_found_code(
            "execution_session_not_found",
            "execution session is unavailable",
        )
    })?;
    let entries = &session.entries;
    let len = entries.len();
    let start = entry_start.min(len);
    let end = entry_end.unwrap_or(len).min(len);
    let slice: Vec<Value> = if end > start {
        entries[start..end].to_vec()
    } else {
        Vec::new()
    };
    Ok(Json(serde_json::json!({
        "session_id": session_id,
        "run_id": run_id,
        "status": status,
        "entry_start": entry_start,
        "entry_end": entry_end,
        "running": running,
        "entries": slice,
    })))
}

/// `POST /api/channels/{id}/work/start`
pub async fn start(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<WorkSnapshot>, ChannelsError> {
    apply_control(&state, &headers, &channel_id, ControlAction::Start).await
}

/// `POST /api/channels/{id}/work/pause`
pub async fn pause(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<WorkSnapshot>, ChannelsError> {
    apply_control(&state, &headers, &channel_id, ControlAction::Pause).await
}

/// `POST /api/channels/{id}/work/resume`
pub async fn resume(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<WorkSnapshot>, ChannelsError> {
    apply_control(&state, &headers, &channel_id, ControlAction::Resume).await
}

/// `POST /api/channels/{id}/work/stop`
pub async fn stop(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<WorkSnapshot>, ChannelsError> {
    apply_control(&state, &headers, &channel_id, ControlAction::Stop).await
}
