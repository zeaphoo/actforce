//! REST surface for channels and messages, plus the incremental sync endpoint.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

use crate::channels::error::ChannelsError;
use crate::channels::icons;
use crate::channels::kinds;
use crate::channels::models::{
    Channel, ChannelCreateRequest, ChannelEvent, ChannelKind, ChannelMessage,
    ChannelUpdateRequest, MessageCreateRequest, MessageUpdateRequest, MessagesQuery,
    SenderKind, SyncQuery, SyncResponse,
};
use crate::channels::store::{self, ChannelUpdate, NewMessage};
use crate::channels::visibility::ChannelVisibility;
use crate::channels::ChannelsState;
use crate::database::DbPool;

const MAX_ATTACHMENTS: usize = 20;
const MAX_MENTIONS: usize = 50;
const MAX_CONTENT_CHARS: usize = 32_000;
const MAX_NAME_CHARS: usize = 100;
const MAX_TOPIC_CHARS: usize = 1_024;
const MAX_CLIENT_MSG_ID_CHARS: usize = 128;
const SYNC_DEFAULT_LIMIT: u32 = 500;
const SYNC_MAX_LIMIT: u32 = 1_000;

// ---------------------------------------------------------------------------
// Identity
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Identity {
    pub id: String,
    pub sender_name: String,
    pub is_admin: bool,
}

pub(crate) fn display_fallback(identity_id: &str) -> String {
    let tail: String = identity_id
        .chars()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("成员-{tail}")
}

/// Resolve an identity that is assumed to exist (WS handshake already checked).
pub async fn resolve_identity_id(
    pool: &DbPool,
    identity_id: &str,
) -> Result<Identity, ChannelsError> {
    let identity_id = identity_id.trim();
    if identity_id.is_empty() {
        return Err(ChannelsError::IdentityRequired);
    }

    let row = sqlx::query(
        r#"
        SELECT u.display_name AS display_name, u.role AS role
        FROM user_identities ui
        LEFT JOIN users u ON u.id = ui.user_id
        WHERE ui.id = ?
        "#,
    )
    .bind(identity_id)
    .fetch_optional(pool)
    .await?;

    match row {
        Some(row) => {
            let display_name: Option<String> = row.get("display_name");
            let role: Option<String> = row.get("role");
            Ok(Identity {
                id: identity_id.to_string(),
                sender_name: display_name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| display_fallback(identity_id)),
                is_admin: role.as_deref() == Some("admin"),
            })
        }
        None => {
            // Same anonymous flow as chat: create the identity on first use.
            sqlx::query("INSERT OR IGNORE INTO user_identities (id) VALUES (?)")
                .bind(identity_id)
                .execute(pool)
                .await?;
            Ok(Identity {
                id: identity_id.to_string(),
                sender_name: display_fallback(identity_id),
                is_admin: false,
            })
        }
    }
}

pub async fn resolve_identity(
    pool: &DbPool,
    headers: &HeaderMap,
) -> Result<Identity, ChannelsError> {
    let identity_id = headers
        .get("X-Identity-Id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or(ChannelsError::IdentityRequired)?;
    resolve_identity_id(pool, identity_id).await
}

pub async fn identity_still_valid(pool: &DbPool, identity_id: &str) -> bool {
    let row: Option<(String,)> = sqlx::query_as("SELECT id FROM user_identities WHERE id = ?")
        .bind(identity_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    row.is_some()
}

async fn visibility_for(
    state: &ChannelsState,
    identity: &Identity,
) -> Result<crate::channels::visibility::Visibility, ChannelsError> {
    state
        .visibility
        .visible(&state.pool, &identity.id)
        .await
        .map_err(|error| ChannelsError::internal(error.to_string()))
}

/// Load a channel the identity is allowed to see. A channel outside the
/// visibility set is reported as 404 so its existence does not leak.
pub async fn visible_channel(
    state: &ChannelsState,
    identity: &Identity,
    channel_id: &str,
) -> Result<Channel, ChannelsError> {
    let visibility = visibility_for(state, identity).await?;
    if !visibility.allows(channel_id) {
        return Err(ChannelsError::NotFound("channel"));
    }
    store::get_channel(&state.pool, channel_id)
        .await?
        .ok_or(ChannelsError::NotFound("channel"))
}

pub fn broadcast_event(state: &ChannelsState, event: &ChannelEvent) {
    if let Ok(text) = serde_json::to_string(event) {
        state.hub.broadcast(Arc::<str>::from(text));
    }
}

pub(crate) fn require_owner_or_admin(channel: &Channel, identity: &Identity) -> Result<(), ChannelsError> {
    if channel.owner_identity_id == identity.id || identity.is_admin {
        Ok(())
    } else {
        Err(ChannelsError::Forbidden)
    }
}

fn require_sender_or_admin(message: &ChannelMessage, identity: &Identity) -> Result<(), ChannelsError> {
    if message.sender_id == identity.id || identity.is_admin {
        Ok(())
    } else {
        Err(ChannelsError::Forbidden)
    }
}

// ---------------------------------------------------------------------------
// Channels
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    include_archived: Option<String>,
}

impl ListQuery {
    fn include_archived(&self) -> bool {
        matches!(
            self.include_archived.as_deref(),
            Some("1" | "true" | "yes" | "on")
        )
    }
}

pub async fn list(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<Channel>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let visibility = visibility_for(&state, &identity).await?;
    let channels = store::list_channels(&state.pool, query.include_archived()).await?;
    Ok(Json(
        channels
            .into_iter()
            .filter(|channel| visibility.allows(&channel.id))
            .collect(),
    ))
}

pub async fn create(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Json(request): Json<ChannelCreateRequest>,
) -> Result<Json<Channel>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let kind = match request.kind.as_deref() {
        None => ChannelKind::Chat,
        Some(value) => ChannelKind::parse(value).ok_or_else(|| {
            ChannelsError::bad_request(
                "invalid_kind",
                format!("unsupported channel kind: {value}"),
            )
        })?,
    };

    let name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(name) = name {
        if name.chars().count() > MAX_NAME_CHARS {
            return Err(ChannelsError::bad_request("invalid_name", "name is too long"));
        }
    }
    if let Some(topic) = request.topic.as_deref() {
        if topic.chars().count() > MAX_TOPIC_CHARS {
            return Err(ChannelsError::bad_request("invalid_topic", "topic is too long"));
        }
    }

    let icon = request
        .icon
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(icon) = icon {
        icons::validate_icon(icon)
            .map_err(|reason| ChannelsError::bad_request("invalid_icon", reason))?;
    }
    let icon_color = request
        .icon_color
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(color) = icon_color {
        icons::validate_icon_color(color)
            .map_err(|reason| ChannelsError::bad_request("invalid_icon_color", reason))?;
    }

    let mut recipients = request.recipients.unwrap_or_default();
    recipients.retain(|value| !value.trim().is_empty());
    recipients.sort();
    recipients.dedup();

    match kind {
        ChannelKind::Chat | ChannelKind::Category | ChannelKind::Support | ChannelKind::Work => {
            if name.is_none() {
                return Err(ChannelsError::bad_request(
                    "name_required",
                    "text and category channels need a name",
                ));
            }
        }
        ChannelKind::Dm | ChannelKind::GroupDm => {
            if recipients.is_empty() {
                return Err(ChannelsError::bad_request(
                    "recipients_required",
                    "dm and group_dm channels need recipients",
                ));
            }
        }
    }

    let settings = request.settings.unwrap_or_else(|| json!({}));
    kinds::validate_settings(kind, &settings)
        .map_err(|reason| ChannelsError::bad_request("invalid_settings", reason))?;

    let agent_requested = request.agent.is_some();
    let agent = request.agent.unwrap_or_else(|| json!({}));
    let supports_agent = kinds::capabilities(kind)
        .sections
        .contains(&kinds::SettingSection::Agent);
    if supports_agent || agent_requested {
        kinds::validate_agent(kind, &agent)
            .map_err(|reason| ChannelsError::bad_request("invalid_agent", reason))?;
    }

    if kind == ChannelKind::Work {
        let (channel, event) = crate::channels::work::create_work_channel(
            &state,
            crate::channels::work::NewWorkChannel {
                owner_identity_id: &identity.id,
                name,
                icon,
                icon_color,
                topic: request.topic.as_deref().map(str::trim),
                position: request.position.unwrap_or(0),
                recipients: &recipients,
                settings: &settings,
                agent: &agent,
            },
        )
        .await?;
        broadcast_event(&state, &event);
        return Ok(Json(channel));
    }

    let (channel, event) = store::create_channel(
        &state.pool,
        store::NewChannel {
            owner_identity_id: &identity.id,
            kind,
            name,
            icon,
            icon_color,
            topic: request.topic.as_deref().map(str::trim),
            position: request.position.unwrap_or(0),
            recipients: &recipients,
            settings: &settings,
            agent: if agent_requested { Some(&agent) } else { None },
        },
    )
    .await?;
    broadcast_event(&state, &event);
    Ok(Json(channel))
}

/// Identities the caller may start a DM with. Channels use identity ids (not
/// user ids) as participants, so the sidebar needs this list to build a DM.
#[derive(Debug, serde::Serialize)]
pub struct IdentitySummary {
    pub id: String,
    pub display_name: String,
}

pub async fn list_identities(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
) -> Result<Json<Vec<IdentitySummary>>, ChannelsError> {
    resolve_identity(&state.pool, &headers).await?;
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"
        SELECT ui.id, u.display_name
        FROM user_identities ui
        JOIN users u ON u.id = ui.user_id
        ORDER BY COALESCE(u.display_name, ui.id) ASC
        LIMIT 500
        "#,
    )
    .fetch_all(&state.pool)
    .await?;

    Ok(Json(
        rows.into_iter()
            .map(|(id, display_name)| IdentitySummary {
                display_name: display_name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| display_fallback(&id)),
                id,
            })
            .collect(),
    ))
}

/// `GET /api/channel-kinds` (also mounted as `/api/channels/kinds`): the kind
/// matrix clients render from, so they never branch on `kind` themselves.
pub async fn channel_kinds() -> Json<Value> {
    Json(json!({ "kinds": kinds::all_kinds() }))
}

pub async fn get(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<Channel>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &channel_id).await?;
    Ok(Json(channel))
}

pub async fn update(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Json(request): Json<ChannelUpdateRequest>,
) -> Result<Json<Channel>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &channel_id).await?;
    require_owner_or_admin(&channel, &identity)?;

    let name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(name) = name {
        if name.chars().count() > MAX_NAME_CHARS {
            return Err(ChannelsError::bad_request("invalid_name", "name is too long"));
        }
    }
    if let Some(topic) = request.topic.as_deref() {
        if topic.chars().count() > MAX_TOPIC_CHARS {
            return Err(ChannelsError::bad_request("invalid_topic", "topic is too long"));
        }
    }

    let icon = match request.icon {
        Some(value) => {
            let trimmed = value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if let Some(icon) = trimmed {
                icons::validate_icon(icon)
                    .map_err(|reason| ChannelsError::bad_request("invalid_icon", reason))?;
            }
            trimmed.map(str::to_string)
        }
        None => channel.icon.clone(),
    };
    let icon_color = match request.icon_color {
        Some(value) => {
            let trimmed = value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if let Some(color) = trimmed {
                icons::validate_icon_color(color)
                    .map_err(|reason| ChannelsError::bad_request("invalid_icon_color", reason))?;
            }
            trimmed.map(str::to_string)
        }
        None => channel.icon_color.clone(),
    };

    if request.settings.is_some() {
        return Err(ChannelsError::bad_request(
            "use_settings_endpoint",
            "patch settings through /api/channels/{id}/settings, /agent or /appearance",
        ));
    }

    // Archiving a work channel stops and removes its bound AutonomyAgent
    // before flipping `archived`, so it can never keep running/auto-waking.
    // Already-archived channels are idempotent and skip cleanup; unarchiving
    // never silently recreates a removed binding.
    if channel.kind == ChannelKind::Work
        && request.archived == Some(true)
        && !channel.archived
    {
        crate::channels::work::recover::stop_and_unbind_work_agent(&state, &channel_id).await?;
    }

    let updated = store::update_channel(
        &state.pool,
        &channel_id,
        ChannelUpdate {
            name: name.or(channel.name.as_deref()),
            icon: Some(icon.as_deref()),
            icon_color: Some(icon_color.as_deref()),
            topic: request.topic.as_deref().map(str::trim).or(channel.topic.as_deref()),
            position: request.position,
            archived: request.archived,
            ..Default::default()
        },
    )
    .await?
    .ok_or(ChannelsError::NotFound("channel"))?;

    if updated.0.kind == ChannelKind::Work {
        tracing::info!(
            channel_id = %updated.0.id,
            archived = updated.0.archived,
            status = if updated.0.archived { "archived" } else { "updated" },
            event_type = "channel.update",
            "work channel updated"
        );
    }
    broadcast_event(&state, &updated.1);
    Ok(Json(updated.0))
}

/// Patch one configuration section field by field. `null` removes a key so the
/// default applies again; the merged object is validated before it is stored.
async fn patch_section(
    state: &ChannelsState,
    headers: &HeaderMap,
    channel_id: &str,
    patch: Value,
    section: kinds::SettingSection,
) -> Result<Json<Channel>, ChannelsError> {
    let identity = resolve_identity(&state.pool, headers).await?;
    let channel = visible_channel(state, &identity, channel_id).await?;
    require_owner_or_admin(&channel, &identity)?;

    type ValidateSection = fn(ChannelKind, &Value) -> Result<(), String>;
    let (current, validate): (Value, ValidateSection) = match section {
        kinds::SettingSection::Settings => (channel.settings.clone(), kinds::validate_settings),
        kinds::SettingSection::Agent => (channel.agent.clone(), kinds::validate_agent),
        kinds::SettingSection::Appearance => (channel.appearance.clone(), kinds::validate_appearance),
    };
    let code = match section {
        kinds::SettingSection::Settings => "invalid_settings",
        kinds::SettingSection::Agent => "invalid_agent",
        kinds::SettingSection::Appearance => "invalid_appearance",
    };

    let merged = kinds::merge_patch(&current, &patch)
        .map_err(|reason| ChannelsError::bad_request(code, reason))?;
    validate(channel.kind, &merged)
        .map_err(|reason| ChannelsError::bad_request(code, reason))?;

    let mut update = ChannelUpdate {
        name: channel.name.as_deref(),
        topic: channel.topic.as_deref(),
        position: None,
        archived: None,
        ..Default::default()
    };
    match section {
        kinds::SettingSection::Settings => update.settings = Some(merged),
        kinds::SettingSection::Agent => update.agent = Some(merged),
        kinds::SettingSection::Appearance => update.appearance = Some(merged),
    }

    let updated = store::update_channel(&state.pool, channel_id, update)
        .await?
        .ok_or(ChannelsError::NotFound("channel"))?;
    broadcast_event(state, &updated.1);
    if section == kinds::SettingSection::Settings
        && updated.0.kind == ChannelKind::Work
    {
        crate::channels::work::state::sync_work_thinking_interval(state, &updated.0).await;
    }
    Ok(Json(updated.0))
}

pub async fn patch_settings(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Json(patch): Json<Value>,
) -> Result<Json<Channel>, ChannelsError> {
    patch_section(&state, &headers, &channel_id, patch, kinds::SettingSection::Settings).await
}

pub async fn patch_agent(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Json(patch): Json<Value>,
) -> Result<Json<Channel>, ChannelsError> {
    patch_section(&state, &headers, &channel_id, patch, kinds::SettingSection::Agent).await
}

pub async fn patch_appearance(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Json(patch): Json<Value>,
) -> Result<Json<Channel>, ChannelsError> {
    patch_section(&state, &headers, &channel_id, patch, kinds::SettingSection::Appearance).await
}

pub async fn remove(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &channel_id).await?;
    require_owner_or_admin(&channel, &identity)?;

    // Deleting a work channel stops/removes its bound AutonomyAgent first;
    // failures leave the channel intact rather than orphaning an active agent.
    if channel.kind == ChannelKind::Work {
        crate::channels::work::recover::stop_and_unbind_work_agent(&state, &channel_id).await?;
    }

    let event = store::delete_channel(&state.pool, &channel_id)
        .await?
        .ok_or(ChannelsError::NotFound("channel"))?;
    if channel.kind == ChannelKind::Work {
        tracing::info!(
            channel_id = %channel_id,
            status = "deleted",
            event_type = "channel.delete",
            "work channel deleted"
        );
    }
    broadcast_event(&state, &event);
    Ok(Json(json!({ "id": channel_id })))
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

pub async fn list_messages(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<Vec<ChannelMessage>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_channel(&state, &identity, &channel_id).await?;

    if query.before.is_some() && query.after.is_some() {
        return Err(ChannelsError::bad_request(
            "invalid_cursor",
            "before and after are mutually exclusive",
        ));
    }

    let messages = store::list_messages(
        &state.pool,
        store::MessageScope::Channel(&channel_id),
        query.before.as_deref(),
        query.after.as_deref(),
        query.limit.unwrap_or(50),
    )
    .await?;
    Ok(Json(messages))
}

pub(crate) fn validate_message_payload(
    request: &MessageCreateRequest,
) -> Result<(), ChannelsError> {
    let content = request.content.trim();
    let embeds = request.embeds.as_deref().unwrap_or(&[]);

    let attachments = request.attachments.as_deref().unwrap_or(&[]);
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(ChannelsError::bad_request(
            "too_many_attachments",
            format!("at most {MAX_ATTACHMENTS} attachments are allowed"),
        ));
    }
    for attachment in attachments {
        if !attachment.url.starts_with("/api/chat/files/") {
            return Err(ChannelsError::bad_request(
                "invalid_attachment",
                "attachment url must point at /api/chat/files/",
            ));
        }
        if attachment.filename.trim().is_empty() {
            return Err(ChannelsError::bad_request(
                "invalid_attachment",
                "attachment filename is required",
            ));
        }
    }

    let mentions = request.mentions.as_deref().unwrap_or(&[]);
    if mentions.len() > MAX_MENTIONS {
        return Err(ChannelsError::bad_request(
            "too_many_mentions",
            format!("at most {MAX_MENTIONS} mentions are allowed"),
        ));
    }

    if content.is_empty() && embeds.is_empty() {
        return Err(ChannelsError::bad_request(
            "empty_message",
            "content or embeds are required",
        ));
    }
    if request.content.chars().count() > MAX_CONTENT_CHARS {
        return Err(ChannelsError::bad_request(
            "content_too_long",
            "content is too long",
        ));
    }

    if let Some(client_msg_id) = request.client_msg_id.as_deref() {
        if client_msg_id.chars().count() > MAX_CLIENT_MSG_ID_CHARS {
            return Err(ChannelsError::bad_request(
                "invalid_client_msg_id",
                "client_msg_id is too long",
            ));
        }
    }

    Ok(())
}

pub async fn create_message(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Json(request): Json<MessageCreateRequest>,
) -> Result<Json<ChannelMessage>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &channel_id).await?;
    match kinds::capabilities(channel.kind).channel_messages {
        kinds::ChannelMessagePolicy::Allowed => {}
        kinds::ChannelMessagePolicy::ThreadsOnly => {
            return Err(ChannelsError::bad_request(
                "use_thread_endpoint",
                "this channel kind only accepts messages inside a thread",
            ))
        }
        kinds::ChannelMessagePolicy::Forbidden => {
            return Err(ChannelsError::bad_request(
                "not_a_message_channel",
                "this channel kind does not accept messages",
            ))
        }
    }
    validate_message_payload(&request)?;

    if let Some(reference_id) = request.reference_id.as_deref() {
        if store::get_message(&state.pool, &channel_id, reference_id)
            .await?
            .is_none()
        {
            return Err(ChannelsError::bad_request(
                "invalid_reference",
                "reference_id does not point at a message in this channel",
            ));
        }
    }

    let embeds = request.embeds.unwrap_or_default();
    let attachments = request.attachments.unwrap_or_default();
    let mentions = request.mentions.unwrap_or_default();
    let client_msg_id = request
        .client_msg_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let (message, event) = store::create_message(
        &state.pool,
        NewMessage {
            channel_id: &channel_id,
            sender_id: &identity.id,
            sender_kind: SenderKind::User,
            sender_name: &identity.sender_name,
            content: request.content.trim(),
            embeds: &embeds,
            attachments: &attachments,
            mentions: &mentions,
            reference_id: request.reference_id.as_deref(),
            client_msg_id,
            external_id: None,
            thread_id: None,
        },
    )
    .await?;

    let created_new = event.is_some();
    if let Some(event) = event {
        broadcast_event(&state, &event);
    }
    if created_new && channel.kind == ChannelKind::Work {
        match state.autonomy.as_ref() {
            Some(controller) => {
                if let Err(error) = crate::channels::work::adapter::deliver_work_message_input(
                    &state.pool,
                    controller,
                    &channel,
                    &message,
                )
                .await
                {
                    tracing::warn!(
                        channel_id = %channel_id,
                        message_id = %message.id,
                        error = %error,
                        "failed to deliver work channel message to interaction session"
                    );
                }
            }
            None => tracing::warn!(
                channel_id = %channel_id,
                message_id = %message.id,
                "work channel message created without an autonomy controller; input not delivered"
            ),
        }
    }
    Ok(Json(message))
}

pub async fn get_message(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path((channel_id, message_id)): Path<(String, String)>,
) -> Result<Json<ChannelMessage>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_channel(&state, &identity, &channel_id).await?;
    let message = store::get_message(&state.pool, &channel_id, &message_id)
        .await?
        .ok_or(ChannelsError::NotFound("message"))?;
    Ok(Json(message))
}

pub async fn update_message(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path((channel_id, message_id)): Path<(String, String)>,
    Json(request): Json<MessageUpdateRequest>,
) -> Result<Json<ChannelMessage>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_channel(&state, &identity, &channel_id).await?;

    let existing = store::get_message(&state.pool, &channel_id, &message_id)
        .await?
        .ok_or(ChannelsError::NotFound("message"))?;
    require_sender_or_admin(&existing, &identity)?;

    if request.content.chars().count() > MAX_CONTENT_CHARS {
        return Err(ChannelsError::bad_request(
            "content_too_long",
            "content is too long",
        ));
    }

    let (message, event) = store::update_message(&state.pool, &channel_id, &message_id, &request.content)
        .await?
        .ok_or(ChannelsError::NotFound("message"))?;
    broadcast_event(&state, &event);
    Ok(Json(message))
}

pub async fn remove_message(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path((channel_id, message_id)): Path<(String, String)>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_channel(&state, &identity, &channel_id).await?;

    let existing = store::get_message(&state.pool, &channel_id, &message_id)
        .await?
        .ok_or(ChannelsError::NotFound("message"))?;
    require_sender_or_admin(&existing, &identity)?;

    let event = store::delete_message(&state.pool, &channel_id, &message_id)
        .await?
        .ok_or(ChannelsError::NotFound("message"))?;
    broadcast_event(&state, &event);
    Ok(Json(json!({ "id": message_id, "channel_id": channel_id })))
}

// ---------------------------------------------------------------------------
// Sync
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ReadRequest {
    /// The newest message the caller has seen. Omitted means "everything so far".
    pub last_message_id: Option<String>,
}

/// `GET /api/channels/unread` — derived counts, filtered by the same visibility
/// and private-thread rules as every other read path.
pub async fn unread(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let visibility = visibility_for(&state, &identity).await?;
    let mut access = crate::channels::threads::ThreadAccess::with_visibility(
        identity.id.clone(),
        identity.is_admin,
        state.thread_visibility.clone(),
    );

    let counts = store::unread_counts(&state.pool, &identity.id).await?;
    let mut channels = Vec::new();
    let mut threads = Vec::new();
    for entry in counts {
        if !visibility.allows(&entry.channel_id) {
            continue;
        }
        match entry.thread_id {
            None => channels.push(json!({
                "channel_id": entry.channel_id,
                "count": entry.count,
            })),
            Some(thread_id) => {
                if access.allows(&state.pool, &thread_id).await {
                    threads.push(json!({
                        "thread_id": thread_id,
                        "channel_id": entry.channel_id,
                        "count": entry.count,
                    }));
                }
            }
        }
    }

    Ok(Json(json!({ "channels": channels, "threads": threads })))
}

/// `POST /api/channels/{id}/read` — advance the channel timeline cursor.
pub async fn mark_read(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Json(request): Json<ReadRequest>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_channel(&state, &identity, &channel_id).await?;

    let sort_key = store::mark_read(
        &state.pool,
        &identity.id,
        store::MessageScope::Channel(&channel_id),
        request.last_message_id.as_deref(),
    )
    .await?;
    Ok(Json(json!({ "last_sort_key": sort_key })))
}

pub async fn sync(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Query(query): Query<SyncQuery>,
) -> Result<Json<SyncResponse>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let visibility = visibility_for(&state, &identity).await?;

    let since = query.since.max(0);
    let limit = query
        .limit
        .unwrap_or(SYNC_DEFAULT_LIMIT)
        .clamp(1, SYNC_MAX_LIMIT);

    if let Some(oldest) = store::oldest_seq(&state.pool).await? {
        if since < oldest - 1 {
            return Err(ChannelsError::SyncExpired { oldest_seq: oldest });
        }
    }

    let mut events = store::events_since(&state.pool, since, limit.saturating_add(1)).await?;
    let has_more = events.len() > limit as usize;
    if has_more {
        events.truncate(limit as usize);
    }
    let next = events.last().map(|event| event.seq).unwrap_or(since);

    // Visibility is evaluated per event, exactly like the WebSocket replay:
    // private threads must not leak through `sync` either.
    let mut access = crate::channels::threads::ThreadAccess::with_visibility(
        identity.id.clone(),
        identity.is_admin,
        state.thread_visibility.clone(),
    );
    let mut visible = Vec::with_capacity(events.len());
    for event in events {
        if !visibility.allows_optional(event.channel_id.as_deref()) {
            continue;
        }
        if !crate::channels::threads::event_allowed(
            &state.pool,
            &mut access,
            &event.kind,
            &event.data,
        )
        .await
        {
            continue;
        }
        visible.push(event);
    }
    let events = visible;

    Ok(Json(SyncResponse {
        events,
        next,
        has_more,
    }))
}

// Re-export so `mod.rs` and `ws.rs` share one trait object type.
pub type VisibilityHandle = Arc<dyn ChannelVisibility>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::Router;
    use tower::ServiceExt;

    async fn migrated_pool() -> DbPool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("migrations run");
        sqlx::query("INSERT INTO user_identities (id) VALUES ('ui_alice'), ('ui_bob')")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    fn app(pool: DbPool) -> Router {
        crate::channels::router().with_state(ChannelsState::new(pool))
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        identity: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(identity) = identity {
            builder = builder.header("X-Identity-Id", identity);
        }
        let request = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    async fn create_channel(app: &Router, name: &str) -> String {
        let (status, body) = call(
            app,
            "POST",
            "/",
            Some("ui_alice"),
            Some(json!({ "name": name, "kind": "text" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["id"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn identity_header_is_required() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let (status, body) = call(&app, "GET", "/", None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["code"], "identity_required");
    }

    #[tokio::test]
    async fn channel_settings_are_validated_per_kind() {
        let pool = migrated_pool().await;
        let app = app(pool);

        let (status, body) = call(
            &app,
            "POST",
            "/",
            Some("ui_alice"),
            Some(json!({"name": "产品", "settings": {"slowmode_secs": 30}})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["settings"]["slowmode_secs"], 30);

        let (status, body) = call(
            &app,
            "POST",
            "/",
            Some("ui_alice"),
            Some(json!({"name": "拼错", "settings": {"slow_mode": 30}})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "invalid_settings");

        let (status, body) = call(
            &app,
            "POST",
            "/",
            Some("ui_alice"),
            Some(json!({"kind": "dm", "recipients": ["ui_bob"], "settings": {"x": 1}})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "invalid_settings");
    }

    #[tokio::test]
    async fn identities_lists_linked_accounts_only() {
        let pool = migrated_pool().await;
        sqlx::query(
            "INSERT INTO users (id, login_id, display_name) VALUES ('u1', 'alice', 'Alice')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE user_identities SET user_id = 'u1' WHERE id = 'ui_alice'")
            .execute(&pool)
            .await
            .unwrap();

        let app = app(pool);
        let (status, body) = call(&app, "GET", "/identities", Some("ui_alice"), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list = body.as_array().unwrap();
        assert_eq!(list.len(), 1, "anonymous identities are not DM candidates");
        assert_eq!(list[0]["id"], "ui_alice");
        assert_eq!(list[0]["display_name"], "Alice");
    }

    #[tokio::test]
    async fn kind_matrix_is_exposed() {
        let pool = migrated_pool().await;
        let app = app(pool);

        let (status, body) = call(&app, "GET", "/kinds", None, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let kinds = body["kinds"].as_array().unwrap();
        let chat = kinds
            .iter()
            .find(|kind| kind["kind"] == "chat")
            .expect("chat kind");
        assert_eq!(chat["capabilities"]["channel_messages"], "allowed");
        assert_eq!(
            chat["capabilities"]["threads"],
            json!(["public", "private"])
        );
        assert_eq!(chat["capabilities"]["presentation"], "timeline");
        assert!(chat["settings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field == "slowmode_secs"));
    }

    #[tokio::test]
    async fn channel_lifecycle_and_permissions() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let channel_id = create_channel(&app, "product").await;

        let (status, body) = call(&app, "GET", "/", Some("ui_bob"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body.as_array().unwrap().len(), 1);

        let (status, body) = call(
            &app,
            "PATCH",
            &format!("/{channel_id}"),
            Some("ui_bob"),
            Some(json!({ "topic": "hijack" })),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["code"], "forbidden");

        let (status, body) = call(
            &app,
            "PATCH",
            &format!("/{channel_id}"),
            Some("ui_alice"),
            Some(json!({ "topic": "roadmap", "archived": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["topic"], "roadmap");
        assert_eq!(body["archived"], true);

        let (status, body) = call(&app, "GET", "/", Some("ui_alice"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body.as_array().unwrap().len(), 0);

        let (status, _) = call(&app, "GET", "/?include_archived=1", Some("ui_alice"), None).await;
        assert_eq!(status, StatusCode::OK);

        let (status, _) = call(
            &app,
            "DELETE",
            &format!("/{channel_id}"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, _) = call(
            &app,
            "DELETE",
            &format!("/{channel_id}"),
            Some("ui_alice"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, body) = call(&app, "GET", &format!("/{channel_id}"), Some("ui_alice"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["code"], "not_found");
    }

    #[tokio::test]
    async fn messages_paginate_and_ignore_forged_sender() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let channel_id = create_channel(&app, "chat").await;

        for index in 0..3 {
            let (status, body) = call(
                &app,
                "POST",
                &format!("/{channel_id}/messages"),
                Some("ui_alice"),
                Some(json!({
                    "content": format!("message {index}"),
                    "sender_id": "ui_bob",
                    "sender_name": "Mallory",
                })),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["sender_id"], "ui_alice");
            assert_ne!(body["sender_name"], "Mallory");
        }

        let (status, body) = call(
            &app,
            "GET",
            &format!("/{channel_id}/messages?limit=2"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let messages = body.as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["content"], "message 2");

        let cursor = messages[0]["id"].as_str().unwrap();
        let (status, body) = call(
            &app,
            "GET",
            &format!("/{channel_id}/messages?before={cursor}"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body.as_array().unwrap().len(), 1);

        let (status, body) = call(
            &app,
            "GET",
            &format!("/{channel_id}/messages?before={cursor}&after={cursor}"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["code"], "invalid_cursor");
    }

    #[tokio::test]
    async fn category_channels_reject_messages() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let (status, body) = call(
            &app,
            "POST",
            "/",
            Some("ui_alice"),
            Some(json!({ "name": "section", "kind": "category" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let channel_id = body["id"].as_str().unwrap();

        let (status, body) = call(
            &app,
            "POST",
            &format!("/{channel_id}/messages"),
            Some("ui_alice"),
            Some(json!({ "content": "nope" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["code"], "not_a_message_channel");
    }

    #[tokio::test]
    async fn unknown_channel_kind_is_a_bad_request() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let (status, body) = call(
            &app,
            "POST",
            "/",
            Some("ui_alice"),
            Some(json!({ "kind": "thread", "name": "x" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["code"], "invalid_kind");
    }

    #[tokio::test]
    async fn attachments_are_validated() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let channel_id = create_channel(&app, "files").await;

        let (status, body) = call(
            &app,
            "POST",
            &format!("/{channel_id}/messages"),
            Some("ui_alice"),
            Some(json!({
                "content": "",
                "attachments": [{ "filename": "a.pdf", "size": 10, "url": "https://evil.example/a.pdf" }]
            })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["code"], "invalid_attachment");

        let (status, body) = call(
            &app,
            "POST",
            &format!("/{channel_id}/messages"),
            Some("ui_alice"),
            Some(json!({
                "content": "see attached",
                "attachments": [{ "filename": "a.pdf", "size": 10, "url": "/api/chat/files/cv/a.pdf" }]
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["attachments"][0]["filename"], "a.pdf");
    }

    #[tokio::test]
    async fn unread_counts_and_mark_read_endpoint() {
        let pool = migrated_pool().await;
        let app = app(pool);

        let (_, channel) = call(
            &app,
            "POST",
            "/",
            Some("ui_alice"),
            Some(json!({"name": "chat"})),
        )
        .await;
        let channel_id = channel["id"].as_str().unwrap().to_string();

        call(
            &app,
            "POST",
            &format!("/{channel_id}/messages"),
            Some("ui_bob"),
            Some(json!({"content": "hi"})),
        )
        .await;

        let (status, body) = call(&app, "GET", "/unread", Some("ui_alice"), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["channels"][0]["channel_id"], channel_id);
        assert_eq!(body["channels"][0]["count"], 1);

        // The sender's own message is never unread for them.
        let (_, body) = call(&app, "GET", "/unread", Some("ui_bob"), None).await;
        assert!(body["channels"].as_array().unwrap().is_empty());

        let (status, body) = call(
            &app,
            "POST",
            &format!("/{channel_id}/read"),
            Some("ui_alice"),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let (_, body) = call(&app, "GET", "/unread", Some("ui_alice"), None).await;
        assert!(body["channels"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn sync_returns_cursor_and_expires() {
        let pool = migrated_pool().await;
        let app = app(pool.clone());
        let channel_id = create_channel(&app, "sync").await;
        call(
            &app,
            "POST",
            &format!("/{channel_id}/messages"),
            Some("ui_alice"),
            Some(json!({ "content": "one" })),
        )
        .await;
        call(
            &app,
            "POST",
            &format!("/{channel_id}/messages"),
            Some("ui_alice"),
            Some(json!({ "content": "two" })),
        )
        .await;

        let (status, body) = call(&app, "GET", "/sync?since=0&limit=1", Some("ui_alice"), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["events"].as_array().unwrap().len(), 1);
        assert_eq!(body["has_more"], true);
        let next = body["next"].as_i64().unwrap();

        let (status, body) = call(
            &app,
            "GET",
            &format!("/sync?since={next}"),
            Some("ui_alice"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!body["events"].as_array().unwrap().is_empty());

        // Drop the first events so `since = 0` is outside the retained range.
        sqlx::query("DELETE FROM channel_events WHERE seq <= ?")
            .bind(next)
            .execute(&pool)
            .await
            .unwrap();
        let (status, body) = call(&app, "GET", "/sync?since=0", Some("ui_alice"), None).await;
        assert_eq!(status, StatusCode::GONE);
        assert_eq!(body["code"], "sync_expired");
        assert!(body["oldest_seq"].as_i64().unwrap() > 1);
    }

    #[tokio::test]
    async fn message_edit_and_delete_require_sender_or_admin() {
        let pool = migrated_pool().await;
        let app = app(pool.clone());
        let channel_id = create_channel(&app, "edits").await;
        let (_, message) = call(
            &app,
            "POST",
            &format!("/{channel_id}/messages"),
            Some("ui_alice"),
            Some(json!({ "content": "draft" })),
        )
        .await;
        let message_id = message["id"].as_str().unwrap();

        let (status, _) = call(
            &app,
            "PATCH",
            &format!("/{channel_id}/messages/{message_id}"),
            Some("ui_bob"),
            Some(json!({ "content": "changed" })),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, body) = call(
            &app,
            "PATCH",
            &format!("/{channel_id}/messages/{message_id}"),
            Some("ui_alice"),
            Some(json!({ "content": "changed" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["content"], "changed");
        assert!(body["edited_at"].is_string());

        let (status, _) = call(
            &app,
            "DELETE",
            &format!("/{channel_id}/messages/{message_id}"),
            Some("ui_alice"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn visibility_seam_filters_every_read_path() {
        let pool = migrated_pool().await;
        let admin_app = app(pool.clone());
        let visible = create_channel(&admin_app, "visible").await;
        let hidden = create_channel(&admin_app, "hidden").await;

        struct OnlyVisible(HashSet<String>);

        #[async_trait::async_trait]
        impl ChannelVisibility for OnlyVisible {
            async fn visible(
                &self,
                _pool: &DbPool,
                _identity_id: &str,
            ) -> anyhow::Result<crate::channels::visibility::Visibility> {
                Ok(crate::channels::visibility::Visibility::Only(self.0.clone()))
            }
        }

        let restricted = ChannelsState::with_visibility(
            pool,
            Arc::new(OnlyVisible([visible.clone()].into_iter().collect())),
        );
        let app = crate::channels::router().with_state(restricted);

        let (status, body) = call(&app, "GET", "/", Some("ui_bob"), None).await;
        assert_eq!(status, StatusCode::OK);
        let ids: Vec<_> = body
            .as_array()
            .unwrap()
            .iter()
            .map(|channel| channel["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(ids, vec![visible.clone()]);

        let (status, _) = call(&app, "GET", &format!("/{visible}"), Some("ui_bob"), None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = call(&app, "GET", &format!("/{hidden}"), Some("ui_bob"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["code"], "not_found");

        let (status, _) = call(
            &app,
            "POST",
            &format!("/{hidden}/messages"),
            Some("ui_bob"),
            Some(json!({ "content": "leak?" })),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, body) = call(&app, "GET", "/sync?since=0", Some("ui_bob"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["channel_id"] != hidden));
    }
}
