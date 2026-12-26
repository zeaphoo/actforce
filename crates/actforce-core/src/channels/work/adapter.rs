//! Bidirectional adapters between a work channel's main timeline and the
//! bound autonomy agent's shared interaction session.
//!
//! * Channel -> interaction: only `sender_kind = user` messages from current
//!   work-channel participants are normalized into [`AutonomyInput`]. Agent,
//!   system and contact messages never enter the interaction queue (loop
//!   prevention). Every participant shares the same interaction session.
//! * Interaction -> channel: replies/notifications from the interaction role
//!   are written as `sender_kind = agent` messages with deterministic
//!   idempotency keys (`work-reply:<source message id>` /
//!   `work-note:<event or message id>`), broadcast through the channel hub.
//!
//! Binding resolution uses the deterministic agent id (`work_<channel_id>`)
//! persisted by work-channel creation. No new database tables are involved.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::autonomy::{
    AutonomyController, AutonomyInput, OutboundKind, OutboundMessage, OutputAdapter,
    ReceiveOutcome,
};
use crate::channels::error::ChannelsError;
use crate::channels::hub::ChannelHub;
use crate::channels::models::{Channel, ChannelEvent, ChannelKind, ChannelMessage, SenderKind};
use crate::channels::store::{self, NewMessage};
use crate::channels::work::participants::{
    agent_participant_id, can_view_channel, is_workspace_admin,
};
use crate::channels::work::{parse_work_channel_id, resolve_bound_agent_id};
use crate::channels::ChannelsState;
use crate::database::DbPool;

/// Prefix of the durable reply idempotency key derived from a source message.
pub const WORK_REPLY_CLIENT_PREFIX: &str = "work-reply:";
/// Prefix of the durable notification idempotency key.
pub const WORK_NOTE_CLIENT_PREFIX: &str = "work-note:";

/// Normalize one channel message into an [`AutonomyInput`], or return `None`
/// when the message must not trigger the interaction session.
///
/// Eligibility is enforced against the database: the channel must be an
/// active work channel, the message must be on the main timeline, its sender
/// must be `user`, and the sender must currently be a participant (owner,
/// stored member or workspace admin). The sender's management permission is
/// derived server-side from the channel owner / workspace admin role and
/// never trusted from the request body.
pub async fn work_message_to_input(
    pool: &DbPool,
    channel: &Channel,
    message: &ChannelMessage,
) -> Result<Option<AutonomyInput>, ChannelsError> {
    if channel.kind != ChannelKind::Work
        || channel.archived
        || message.channel_id != channel.id
        || message.thread_id.is_some()
        || message.sender_kind != SenderKind::User
    {
        return Ok(None);
    }
    let sender_id = message.sender_id.trim();
    if sender_id.is_empty() || sender_id.starts_with("agent:") {
        return Ok(None);
    }

    let is_admin = is_workspace_admin(pool, sender_id).await?;
    if !can_view_channel(pool, channel, sender_id, is_admin).await? {
        return Ok(None);
    }
    let can_manage = channel.owner_identity_id == sender_id || is_admin;

    let base_text = message.content.trim();
    let attachments: Vec<Value> = message
        .attachments
        .iter()
        .map(|attachment| {
            json!({
                "filename": attachment.filename,
                "contentType": attachment.content_type,
                "size": attachment.size,
                "url": attachment.url,
            })
        })
        .collect();
    let mut text = base_text.to_string();
    if !message.attachments.is_empty() {
        let summaries: Vec<String> = message
            .attachments
            .iter()
            .map(|attachment| format!("[附件: {}]", attachment.filename.trim()))
            .collect();
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&summaries.join(" "));
    }
    if text.is_empty() && !message.embeds.is_empty() {
        text = format!("[嵌入内容 x{}]", message.embeds.len());
    }
    if text.is_empty() {
        return Ok(None);
    }

    let payload = json!({
        "channelId": channel.id,
        "messageId": message.id,
        "senderId": sender_id,
        "senderName": message.sender_name,
        "senderKind": "user",
        "text": base_text,
        "attachments": attachments,
        "referenceId": message.reference_id,
        "createdAt": message.created_at,
    });
    let metadata = json!({
        "channelId": channel.id,
        "source": "work_channel",
        "messageId": message.id,
        "senderId": sender_id,
        "senderName": message.sender_name,
        "senderKind": "user",
        "canManage": can_manage,
    });

    Ok(Some(
        AutonomyInput::new(&message.id, text)
            .with_conversation_id(&channel.id)
            .with_sender(sender_id)
            .with_payload(payload)
            .with_metadata(metadata),
    ))
}

/// Deliver one channel message to the interaction session of the work
/// channel's bound autonomy agent. Returns `Ok(None)` when the message is not
/// eligible (for example agent/system messages) and otherwise the controller
/// receive outcome.
pub async fn deliver_work_message_input(
    pool: &DbPool,
    controller: &Arc<AutonomyController>,
    channel: &Channel,
    message: &ChannelMessage,
) -> Result<Option<ReceiveOutcome>, ChannelsError> {
    let Some(input) = work_message_to_input(pool, channel, message).await? else {
        return Ok(None);
    };
    let agent_id = resolve_bound_agent_id(controller, &channel.id)
        .map_err(|error| ChannelsError::unavailable(error.code(), error.to_string()))?;
    let outcome = controller
        .receive_input(&agent_id, input)
        .await
        .map_err(|error| ChannelsError::internal(error.to_string()))?;
    let status = match &outcome {
        ReceiveOutcome::Accepted { .. } => "accepted",
        ReceiveOutcome::Duplicate => "duplicate",
    };
    tracing::debug!(
        channel_id = %channel.id,
        agent_id = %agent_id,
        message_id = %message.id,
        sender_id = %message.sender_id,
        status,
        event_type = "work.input",
        "work channel message delivered to interaction session"
    );
    Ok(Some(outcome))
}

/// Replay user messages on a work channel's main timeline that have no durable
/// agent reply yet (`client_msg_id = work-reply:<source message id>`).
///
/// Messages are scanned in chronological order. Already-replied messages are
/// skipped; replayed messages that the controller already accepted are safely
/// discarded as `ReceiveOutcome::Duplicate`, and the output adapter's
/// `work-reply:<source id>` key guarantees no duplicate channel message.
pub async fn replay_unanswered_work_messages(
    pool: &DbPool,
    controller: &Arc<AutonomyController>,
    channel_id: &str,
) -> Result<usize, ChannelsError> {
    let Some(channel) = store::get_channel(pool, channel_id).await? else {
        return Ok(0);
    };
    if channel.kind != ChannelKind::Work || channel.archived {
        return Ok(0);
    }
    let messages = store::list_channel_messages_ascending(pool, channel_id).await?;
    let replied: HashSet<String> = messages
        .iter()
        .filter(|message| message.sender_kind == SenderKind::Agent)
        .filter_map(|message| {
            message
                .client_msg_id
                .as_deref()
                .and_then(|value| value.strip_prefix(WORK_REPLY_CLIENT_PREFIX))
                .map(str::to_owned)
        })
        .collect();

    let mut delivered = 0usize;
    for message in &messages {
        if message.sender_kind != SenderKind::User || replied.contains(&message.id) {
            continue;
        }
        match deliver_work_message_input(pool, controller, &channel, message).await {
            Ok(Some(ReceiveOutcome::Accepted { .. })) => delivered += 1,
            Ok(Some(ReceiveOutcome::Duplicate)) | Ok(None) => {}
            Err(error) => tracing::warn!(
                channel_id = %channel.id,
                message_id = %message.id,
                error = %error,
                "failed to replay work channel message to interaction session"
            ),
        }
    }
    Ok(delivered)
}

/// Recovery-time replay: like [`replay_unanswered_work_messages`], but clears
/// any stale controller dedupe/journal state for each still-unanswered user
/// message before redelivering it to the interaction session. This prevents a
/// message that was journaled as accepted before a crash from being skipped as
/// a duplicate forever. Messages with a durable `work-reply:<id>` are skipped
/// untouched, and output-side idempotency still prevents duplicate replies.
pub async fn replay_unanswered_work_messages_for_recovery(
    pool: &DbPool,
    controller: &Arc<AutonomyController>,
    channel_id: &str,
) -> Result<usize, ChannelsError> {
    let Some(channel) = store::get_channel(pool, channel_id).await? else {
        return Ok(0);
    };
    if channel.kind != ChannelKind::Work || channel.archived {
        return Ok(0);
    }
    let agent_id = resolve_bound_agent_id(controller, channel_id)
        .map_err(|error| ChannelsError::unavailable(error.code(), error.to_string()))?;
    let messages = store::list_channel_messages_ascending(pool, channel_id).await?;
    let replied: HashSet<String> = messages
        .iter()
        .filter(|message| message.sender_kind == SenderKind::Agent)
        .filter_map(|message| {
            message
                .client_msg_id
                .as_deref()
                .and_then(|value| value.strip_prefix(WORK_REPLY_CLIENT_PREFIX))
                .map(str::to_owned)
        })
        .collect();

    let mut delivered = 0usize;
    for message in &messages {
        if message.sender_kind != SenderKind::User || replied.contains(&message.id) {
            continue;
        }
        // Only messages that would actually reach the interaction session are
        // eligible (participant check, non-empty content, main timeline).
        match work_message_to_input(pool, &channel, message).await {
            Ok(Some(_)) => {}
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(
                    channel_id = %channel.id,
                    agent_id = %agent_id,
                    message_id = %message.id,
                    error = %error,
                    status = "skipped",
                    "failed to normalize unanswered work message during recovery"
                );
                continue;
            }
        }
        match controller.forget_input_message(&agent_id, &message.id) {
            Ok(changed) => {
                tracing::debug!(
                    channel_id = %channel.id,
                    agent_id = %agent_id,
                    message_id = %message.id,
                    status = if changed { "dedupe_cleared" } else { "dedupe_absent" },
                    "prepared unanswered work message for recovery replay"
                );
            }
            Err(error) => {
                tracing::warn!(
                    channel_id = %channel.id,
                    agent_id = %agent_id,
                    message_id = %message.id,
                    error = %error,
                    status = "failed",
                    "failed to clear stale dedupe for work message recovery"
                );
                continue;
            }
        }
        match deliver_work_message_input(pool, controller, &channel, message).await {
            Ok(Some(ReceiveOutcome::Accepted { .. })) => {
                delivered += 1;
                tracing::info!(
                    channel_id = %channel.id,
                    agent_id = %agent_id,
                    message_id = %message.id,
                    status = "requeued",
                    "unanswered work message redelivered during recovery"
                );
            }
            Ok(Some(ReceiveOutcome::Duplicate)) | Ok(None) => {}
            Err(error) => tracing::warn!(
                channel_id = %channel.id,
                agent_id = %agent_id,
                message_id = %message.id,
                error = %error,
                status = "failed",
                "failed to replay unanswered work message during recovery"
            ),
        }
    }
    Ok(delivered)
}

/// Replay unanswered messages for every non-archived work channel. Intended
/// for startup recovery; individual channel failures are logged and do not
/// abort the remaining channels.
pub async fn replay_all_work_channels(
    pool: &DbPool,
    controller: &Arc<AutonomyController>,
) -> Result<usize, ChannelsError> {
    let channels = store::list_channels(pool, false).await?;
    let mut delivered = 0usize;
    for channel in channels
        .into_iter()
        .filter(|channel| channel.kind == ChannelKind::Work)
    {
        match replay_unanswered_work_messages(pool, controller, &channel.id).await {
            Ok(count) => delivered += count,
            Err(error) => tracing::warn!(
                channel_id = %channel.id,
                error = %error,
                "failed to replay work channel messages"
            ),
        }
    }
    Ok(delivered)
}

/// Output adapter writing interaction replies/notifications into the main
/// timeline of the work channel bound to `message.agent_id`.
pub struct WorkOutputAdapter {
    pool: DbPool,
    hub: Arc<ChannelHub>,
}

impl WorkOutputAdapter {
    pub fn new(pool: DbPool, hub: Arc<ChannelHub>) -> Self {
        Self { pool, hub }
    }

    async fn send_inner(&self, message: OutboundMessage) -> Result<(), String> {
        let agent_id = message
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "work output message is missing agentId".to_string())?;
        let Some(channel_id) = parse_work_channel_id(agent_id) else {
            return Err(format!(
                "cannot resolve work channel from agentId {agent_id:?}"
            ));
        };
        let channel = store::get_channel(&self.pool, channel_id)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("work channel {channel_id} not found for agent {agent_id}"))?;
        if channel.kind != ChannelKind::Work {
            return Err(format!(
                "channel {channel_id} bound to {agent_id} is not a work channel"
            ));
        }

        let text = message.text.trim();
        if text.is_empty() {
            return Err("work output message text is empty".to_string());
        }

        let (client_msg_id, reply_source) = match message.kind {
            OutboundKind::Reply => {
                let source = message
                    .in_reply_to
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        "work reply is missing the source message id (inReplyTo)".to_string()
                    })?;
                (
                    format!("{WORK_REPLY_CLIENT_PREFIX}{source}"),
                    Some(source.to_string()),
                )
            }
            OutboundKind::Notification => {
                let key = message
                    .event_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| message.message_id.trim());
                if key.is_empty() {
                    return Err(
                        "work notification is missing eventId and messageId".to_string()
                    );
                }
                (
                    format!("{WORK_NOTE_CLIENT_PREFIX}{key}"),
                    message
                        .in_reply_to
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned),
                )
            }
        };

        let reference_id = match reply_source.as_deref() {
            Some(source) => store::get_message(&self.pool, channel_id, source)
                .await
                .map_err(|error| error.to_string())?
                .map(|_| source.to_string()),
            None => None,
        };
        let sender_id = agent_participant_id(channel_id);
        let (created, event) = store::create_message(
            &self.pool,
            NewMessage {
                channel_id,
                sender_id: &sender_id,
                sender_kind: SenderKind::Agent,
                sender_name: "Agent",
                content: text,
                embeds: &[],
                attachments: &[],
                mentions: &[],
                reference_id: reference_id.as_deref(),
                client_msg_id: Some(&client_msg_id),
                external_id: None,
                thread_id: None,
            },
        )
        .await
        .map_err(|error| error.to_string())?;

        match event {
            Some(event) => {
                broadcast_channel_event(&self.hub, &event);
                tracing::debug!(
                    agent_id = %agent_id,
                    channel_id = %channel_id,
                    message_id = %created.id,
                    sender_kind = "agent",
                    status = "delivered",
                    event_type = "message.create",
                    "work output adapter wrote agent message"
                );
            }
            None => {
                tracing::debug!(
                    agent_id = %agent_id,
                    channel_id = %channel_id,
                    message_id = %created.id,
                    status = "duplicate_ignored",
                    event_type = "work.output",
                    "work output adapter duplicate ignored"
                );
            }
        }
        Ok(())
    }
}

#[async_trait]
impl OutputAdapter for WorkOutputAdapter {
    async fn send(&self, message: OutboundMessage) -> Result<(), String> {
        let agent_id = message.agent_id.clone().unwrap_or_default();
        let result = self.send_inner(message).await;
        if let Err(error) = &result {
            tracing::warn!(
                agent_id = %agent_id,
                status = "failed",
                event_type = "work.output",
                error = %error,
                "work output adapter failed to deliver message"
            );
        }
        result
    }
}

fn broadcast_channel_event(hub: &ChannelHub, event: &ChannelEvent) {
    if let Ok(text) = serde_json::to_string(event) {
        hub.broadcast(Arc::<str>::from(text));
    }
}

/// Install the shared work output adapter on the controller held by `state`.
/// Returns false when no autonomy controller is configured.
pub fn configure_work_controller(
    controller: &Arc<AutonomyController>,
    pool: &DbPool,
    hub: Arc<ChannelHub>,
) {
    controller.set_output_adapter(Arc::new(WorkOutputAdapter::new(pool.clone(), hub)));
}

/// Convenience installer used by application startup and tests.
pub fn install_adapters(state: &ChannelsState) -> bool {
    let Some(controller) = state.autonomy.as_ref() else {
        return false;
    };
    configure_work_controller(controller, &state.pool, Arc::clone(&state.hub));
    crate::channels::work::state::configure_work_state_observer(controller, &state.work_events);
    crate::channels::work::records::configure_work_records(
        controller,
        &state.pool,
        Arc::clone(&state.hub),
    );
    true
}
