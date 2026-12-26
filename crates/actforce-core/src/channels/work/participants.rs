//! Work-channel participants: explicit human members plus the bound agent.
//!
//! Participant storage reuses `channels.recipients` for additional human
//! member identity ids only. The owner is implicit through
//! `channels.owner_identity_id`, and the bound AutonomyAgent is represented by
//! the virtual participant `agent:<channel_id>` which is never written to
//! `user_identities`.

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::channels::error::ChannelsError;
use crate::channels::models::{Channel, ChannelEvent, ChannelKind};
use crate::channels::routes::{
    broadcast_event, display_fallback, require_owner_or_admin, resolve_identity, visible_channel,
};
use crate::channels::store::{self, ChannelUpdate};
use crate::channels::work::work_agent_id;
use crate::channels::ChannelsState;
use crate::database::DbPool;

pub const AGENT_PARTICIPANT_PREFIX: &str = "agent:";

/// Virtual participant id for the AutonomyAgent bound to `channel_id`.
pub fn agent_participant_id(channel_id: &str) -> String {
    format!("{AGENT_PARTICIPANT_PREFIX}{channel_id}")
}

pub fn is_agent_participant_id(identity_id: &str) -> bool {
    identity_id.starts_with(AGENT_PARTICIPANT_PREFIX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParticipantRole {
    Owner,
    Member,
    Agent,
}

impl ParticipantRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
            Self::Agent => "agent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParticipantKind {
    User,
    Agent,
}

impl ParticipantKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    pub identity_id: String,
    pub role: ParticipantRole,
    pub kind: ParticipantKind,
    pub display_name: String,
}

/// Extra human member ids persisted in `channels.recipients`, normalized so the
/// owner and virtual agent id are never stored there.
pub fn normalized_member_ids(channel: &Channel) -> Vec<String> {
    let agent_id = agent_participant_id(&channel.id);
    let mut members: Vec<String> = channel
        .recipients
        .iter()
        .map(|value| value.trim().to_string())
        .filter(|value| {
            !value.is_empty()
                && value != &channel.owner_identity_id
                && value != &agent_id
                && !is_agent_participant_id(value)
        })
        .collect();
    members.sort();
    members.dedup();
    members
}

/// Pure visibility predicate for an already-loaded channel. Non-work channels
/// keep the existing workspace-wide behavior; work channels allow only the
/// owner, stored human members and workspace admins.
pub fn channel_visible_to(channel: &Channel, identity_id: &str, is_admin: bool) -> bool {
    if channel.kind != ChannelKind::Work {
        return true;
    }
    if channel.owner_identity_id == identity_id || is_admin {
        return true;
    }
    normalized_member_ids(channel)
        .iter()
        .any(|member| member == identity_id)
}

/// Admin check through identity -> users join. An identity with no linked user
/// row (anonymous identity) is never an admin.
pub async fn is_workspace_admin(
    pool: &DbPool,
    identity_id: &str,
) -> Result<bool, ChannelsError> {
    let row: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM user_identities ui
        JOIN users u ON u.id = ui.user_id
        WHERE ui.id = ? AND u.role = 'admin'
        LIMIT 1
        "#,
    )
    .bind(identity_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// Visibility for a loaded channel, refreshing the admin flag from the
/// database when needed (short-circuits owner/member checks).
pub async fn can_view_channel(
    pool: &DbPool,
    channel: &Channel,
    identity_id: &str,
    is_admin: bool,
) -> Result<bool, ChannelsError> {
    if channel.kind != ChannelKind::Work {
        return Ok(true);
    }
    if channel.owner_identity_id == identity_id {
        return Ok(true);
    }
    if normalized_member_ids(channel)
        .iter()
        .any(|member| member == identity_id)
    {
        return Ok(true);
    }
    if is_admin {
        return Ok(true);
    }
    is_workspace_admin(pool, identity_id).await
}

/// Reusable work-channel visibility helper for session/execution-record reads
/// and realtime delivery. Non-work channels are workspace-visible; work
/// channels require owner, member or admin.
pub async fn can_view_work_channel(
    pool: &DbPool,
    identity_id: &str,
    is_admin: bool,
    channel_id: &str,
) -> Result<bool, ChannelsError> {
    let Some(channel) = store::get_channel(pool, channel_id).await? else {
        return Ok(false);
    };
    can_view_channel(pool, &channel, identity_id, is_admin).await
}

/// Whether `identity_id` is a participant of the work channel `channel_id`.
/// Returns false for missing and non-work channels.
pub async fn is_work_participant(
    pool: &DbPool,
    identity_id: &str,
    is_admin: bool,
    channel_id: &str,
) -> Result<bool, ChannelsError> {
    let Some(channel) = store::get_channel(pool, channel_id).await? else {
        return Ok(false);
    };
    if channel.kind != ChannelKind::Work {
        return Ok(false);
    }
    can_view_channel(pool, &channel, identity_id, is_admin).await
}

async fn identity_display_name(
    pool: &DbPool,
    identity_id: &str,
) -> Result<String, ChannelsError> {
    let row: Option<(Option<String>,)> = sqlx::query_as(
        r#"
        SELECT u.display_name
        FROM user_identities ui
        LEFT JOIN users u ON u.id = ui.user_id
        WHERE ui.id = ?
        "#,
    )
    .bind(identity_id)
    .fetch_optional(pool)
    .await?;

    let display_name = row
        .and_then(|(name,)| name)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| display_fallback(identity_id));
    Ok(display_name)
}

async fn user_participant(
    pool: &DbPool,
    identity_id: &str,
    role: ParticipantRole,
) -> Result<Participant, ChannelsError> {
    Ok(Participant {
        identity_id: identity_id.to_string(),
        role,
        kind: ParticipantKind::User,
        display_name: identity_display_name(pool, identity_id).await?,
    })
}

fn agent_participant(channel: &Channel) -> Participant {
    // AutonomyAgent state currently has no display name field; use the default
    // label until a bound-agent name is persisted.
    let display_name = "Agent".to_string();
    Participant {
        identity_id: agent_participant_id(&channel.id),
        role: ParticipantRole::Agent,
        kind: ParticipantKind::Agent,
        display_name,
    }
}

/// Ordered participant list: owner, agent, then additional human members sorted
/// by identity id.
pub async fn list_participants(
    pool: &DbPool,
    channel: &Channel,
) -> Result<Vec<Participant>, ChannelsError> {
    let mut participants = Vec::new();
    participants.push(
        user_participant(pool, &channel.owner_identity_id, ParticipantRole::Owner).await?,
    );
    if channel.kind == ChannelKind::Work {
        participants.push(agent_participant(channel));
    }
    for member_id in normalized_member_ids(channel) {
        participants.push(user_participant(pool, &member_id, ParticipantRole::Member).await?);
    }
    Ok(participants)
}

/// Add a human workspace identity as a member. Adding the owner, or an already
/// present member, is strictly idempotent and does not write an event.
pub async fn add_participant(
    pool: &DbPool,
    channel: &Channel,
    identity_id: &str,
) -> Result<(Participant, Option<ChannelEvent>), ChannelsError> {
    let target = identity_id.trim();
    if target.is_empty()
        || is_agent_participant_id(target)
        || target == work_agent_id(&channel.id)
    {
        return Err(ChannelsError::bad_request(
            "invalid_participant",
            "participant must be an existing human identity",
        ));
    }

    if target == channel.owner_identity_id {
        let participant = user_participant(pool, target, ParticipantRole::Owner).await?;
        return Ok((participant, None));
    }

    let exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM user_identities WHERE id = ?")
            .bind(target)
            .fetch_optional(pool)
            .await?;
    if exists.is_none() {
        return Err(ChannelsError::bad_request(
            "invalid_participant",
            "participant identity does not exist",
        ));
    }

    let mut members = normalized_member_ids(channel);
    if members.iter().any(|member| member == target) {
        let participant = user_participant(pool, target, ParticipantRole::Member).await?;
        return Ok((participant, None));
    }

    members.push(target.to_string());
    members.sort();
    members.dedup();
    let updated = store::update_channel(
        pool,
        &channel.id,
        ChannelUpdate {
            recipients: Some(&members),
            ..Default::default()
        },
    )
    .await?
    .ok_or(ChannelsError::NotFound("channel"))?;
    let participant = user_participant(pool, target, ParticipantRole::Member).await?;
    Ok((participant, Some(updated.1)))
}

/// Remove an additional human member. The owner and agent are protected with
/// explicit error codes. Removing a non-member is idempotent (no event).
pub async fn remove_participant(
    pool: &DbPool,
    channel: &Channel,
    identity_id: &str,
) -> Result<Option<ChannelEvent>, ChannelsError> {
    let target = identity_id.trim();
    if target == channel.owner_identity_id {
        return Err(ChannelsError::conflict(
            "cannot_remove_owner",
            "the channel owner cannot be removed",
        ));
    }
    if is_agent_participant_id(target) || target == work_agent_id(&channel.id) {
        return Err(ChannelsError::conflict(
            "cannot_remove_agent",
            "the channel agent cannot be removed",
        ));
    }

    let members = normalized_member_ids(channel);
    if !members.iter().any(|member| member == target) {
        return Ok(None);
    }
    let remaining: Vec<String> = members
        .into_iter()
        .filter(|member| member != target)
        .collect();
    let updated = store::update_channel(
        pool,
        &channel.id,
        ChannelUpdate {
            recipients: Some(&remaining),
            ..Default::default()
        },
    )
    .await?
    .ok_or(ChannelsError::NotFound("channel"))?;
    Ok(Some(updated.1))
}

#[derive(Debug, Deserialize)]
pub struct AddParticipantRequest {
    pub identity_id: String,
}

pub async fn list(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<Vec<Participant>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &channel_id).await?;
    let participants = list_participants(&state.pool, &channel).await?;
    Ok(Json(participants))
}

pub async fn add(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Json(request): Json<AddParticipantRequest>,
) -> Result<Json<Participant>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &channel_id).await?;
    require_owner_or_admin(&channel, &identity)?;

    let (participant, event) =
        add_participant(&state.pool, &channel, &request.identity_id).await?;
    let changed = event.is_some();
    if let Some(event) = event {
        broadcast_event(&state, &event);
    }
    tracing::info!(
        channel_id = %channel.id,
        identity_id = %participant.identity_id,
        role = participant.role.as_str(),
        status = if changed { "added" } else { "unchanged" },
        event_type = "channel.participant.add",
        "channel participant added"
    );
    Ok(Json(participant))
}

pub async fn remove(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path((channel_id, identity_id)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &channel_id).await?;
    require_owner_or_admin(&channel, &identity)?;

    let event = remove_participant(&state.pool, &channel, &identity_id).await?;
    let changed = event.is_some();
    if let Some(event) = event {
        broadcast_event(&state, &event);
    }
    tracing::info!(
        channel_id = %channel.id,
        identity_id = %identity_id,
        status = if changed { "removed" } else { "unchanged" },
        event_type = "channel.participant.remove",
        "channel participant removed"
    );
    Ok(Json(json!({ "id": identity_id })))
}
