//! REST surface for support inboxes and tickets.

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use serde_json::{json, Value};

use crate::channels::error::ChannelsError;
use crate::channels::models::{Channel, ChannelMessage, MessageCreateRequest, MessagesQuery};
use crate::channels::routes::{
    broadcast_event, resolve_identity, validate_message_payload, visible_channel, Identity,
};
use crate::channels::support::models::{
    Case, CaseCreateRequest, CaseListQuery, CaseUpdateRequest, Inbox, InboxCreateRequest,
    InboxUpdateRequest,
};
use crate::channels::support::store::{self, CasePatch, CaseReply, NewCase};
use crate::channels::thread_routes::visible_thread;
use crate::channels::ChannelsState;

async fn visible_inbox(
    state: &ChannelsState,
    identity: &Identity,
    channel_id: &str,
) -> Result<Inbox, ChannelsError> {
    let channel = visible_channel(state, identity, channel_id).await?;
    if channel.kind != crate::channels::models::ChannelKind::Support {
        return Err(ChannelsError::NotFound("inbox"));
    }
    store::fetch_inbox(&state.pool, channel_id)
        .await?
        .ok_or(ChannelsError::NotFound("inbox"))
}

fn require_inbox_manager(channel: &Channel, identity: &Identity) -> Result<(), ChannelsError> {
    if channel.owner_identity_id == identity.id || identity.is_admin {
        Ok(())
    } else {
        Err(ChannelsError::Forbidden)
    }
}

pub async fn list_inboxes(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Inbox>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let visibility = state
        .visibility
        .visible(&state.pool, &identity.id)
        .await
        .map_err(|error| ChannelsError::internal(error.to_string()))?;

    let inboxes = store::list_inboxes(&state.pool)
        .await?
        .into_iter()
        .filter(|inbox| visibility.allows(&inbox.channel_id))
        .collect();
    Ok(Json(inboxes))
}

pub async fn create_inbox(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Json(request): Json<InboxCreateRequest>,
) -> Result<Json<Inbox>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let (inbox, event) = store::create_inbox(&state.pool, &identity.id, &request).await?;
    broadcast_event(&state, &event);
    Ok(Json(inbox))
}

pub async fn get_inbox(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(inbox_id): Path<String>,
) -> Result<Json<Inbox>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    Ok(Json(visible_inbox(&state, &identity, &inbox_id).await?))
}

pub async fn update_inbox(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(inbox_id): Path<String>,
    Json(request): Json<InboxUpdateRequest>,
) -> Result<Json<Inbox>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &inbox_id).await?;
    if channel.kind != crate::channels::models::ChannelKind::Support {
        return Err(ChannelsError::NotFound("inbox"));
    }
    require_inbox_manager(&channel, &identity)?;

    let (inbox, event) = store::update_inbox(&state.pool, &inbox_id, &request)
        .await?
        .ok_or(ChannelsError::NotFound("inbox"))?;
    broadcast_event(&state, &event);
    Ok(Json(inbox))
}

pub async fn remove_inbox(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(inbox_id): Path<String>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &inbox_id).await?;
    if channel.kind != crate::channels::models::ChannelKind::Support {
        return Err(ChannelsError::NotFound("inbox"));
    }
    require_inbox_manager(&channel, &identity)?;

    if let Some(event) = store::delete_inbox(&state.pool, &inbox_id).await? {
        broadcast_event(&state, &event);
    }
    Ok(Json(json!({ "id": inbox_id })))
}

pub async fn list_cases(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(inbox_id): Path<String>,
    Query(query): Query<CaseListQuery>,
) -> Result<Json<Vec<Case>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_inbox(&state, &identity, &inbox_id).await?;

    let cases = store::list_cases(
        &state.pool,
        &inbox_id,
        query.status.as_deref(),
        query.before.as_deref(),
        query.limit.unwrap_or(50),
    )
    .await?;
    Ok(Json(cases))
}

pub async fn create_case(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(inbox_id): Path<String>,
    Json(request): Json<CaseCreateRequest>,
) -> Result<Json<Case>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_inbox(&state, &identity, &inbox_id).await?;

    let (case, event) = store::create_case(
        &state.pool,
        NewCase {
            channel_id: &inbox_id,
            owner_identity_id: &identity.id,
            external_key: request.contact_external_key.as_deref(),
            contact_name: request.contact_name.as_deref(),
            contact_email: request.contact_email.as_deref(),
            subject: request.subject.as_deref(),
        },
    )
    .await?;
    broadcast_event(&state, &event);
    Ok(Json(case))
}

pub async fn get_case(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
) -> Result<Json<Case>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_thread(&state, &identity, &case_id).await?;
    let case = store::fetch_case(&state.pool, &case_id)
        .await?
        .ok_or(ChannelsError::NotFound("case"))?;
    Ok(Json(case))
}

pub async fn update_case(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
    Json(request): Json<CaseUpdateRequest>,
) -> Result<Json<Case>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_thread(&state, &identity, &case_id).await?;
    let _current = store::fetch_case(&state.pool, &case_id)
        .await?
        .ok_or(ChannelsError::NotFound("case"))?;

    let case = store::update_case(
        &state.pool,
        &case_id,
        CasePatch {
            subject: request.subject.as_deref(),
            status: request.status.as_deref(),
        },
    )
    .await?
    .ok_or(ChannelsError::NotFound("case"))?;
    Ok(Json(case))
}

pub async fn list_case_messages(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<Vec<ChannelMessage>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_thread(&state, &identity, &case_id).await?;

    if query.before.is_some() && query.after.is_some() {
        return Err(ChannelsError::bad_request(
            "invalid_cursor",
            "before and after are mutually exclusive",
        ));
    }
    let messages = store::case_messages(
        &state.pool,
        &case_id,
        query.before.as_deref(),
        query.after.as_deref(),
        query.limit.unwrap_or(50),
    )
    .await?;
    Ok(Json(messages))
}

pub async fn create_case_message(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
    Json(request): Json<MessageCreateRequest>,
) -> Result<Json<ChannelMessage>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let (thread, _channel) = visible_thread(&state, &identity, &case_id).await?;
    if thread.locked {
        return Err(ChannelsError::conflict(
            "thread_locked",
            "this ticket is locked",
        ));
    }
    validate_message_payload(&request)?;

    let case = store::fetch_case(&state.pool, &case_id)
        .await?
        .ok_or(ChannelsError::NotFound("case"))?;

    let (message, event) = store::send_case_message(
        &state.pool,
        &case,
        CaseReply {
            content: request.content.trim(),
            sender_id: &identity.id,
            sender_name: &identity.sender_name,
            client_msg_id: request.client_msg_id.as_deref(),
        },
    )
    .await?;
    if let Some(event) = event {
        broadcast_event(&state, &event);
    }
    Ok(Json(message))
}

pub async fn create_note(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
    Json(request): Json<MessageCreateRequest>,
) -> Result<Json<ChannelMessage>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_thread(&state, &identity, &case_id).await?;
    let case = store::fetch_case(&state.pool, &case_id)
        .await?
        .ok_or(ChannelsError::NotFound("case"))?;

    if request.content.trim().is_empty() {
        return Err(ChannelsError::bad_request("empty_message", "note is empty"));
    }
    let (message, event) = store::create_case_note(
        &state.pool,
        &case,
        &identity.id,
        &identity.sender_name,
        request.content.trim(),
    )
    .await?;
    if let Some(event) = event {
        broadcast_event(&state, &event);
    }
    Ok(Json(message))
}

pub async fn inbox_stats(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(inbox_id): Path<String>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_inbox(&state, &identity, &inbox_id).await?;
    Ok(Json(store::inbox_stats(&state.pool, &inbox_id).await?))
}
