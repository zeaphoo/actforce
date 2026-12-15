//! REST surface for support tickets.

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::Json;
use serde_json::Value;

use crate::channels::error::ChannelsError;
use crate::channels::models::{
    Channel, ChannelKind, ChannelMessage, MessageCreateRequest, MessagesQuery,
};
use crate::channels::routes::{
    broadcast_event, resolve_identity, validate_message_payload, visible_channel, Identity,
};
use crate::channels::support::files;
use crate::channels::support::models::{Case, CaseCreateRequest, CaseListQuery, CaseUpdateRequest};
use crate::channels::support::store::{self, CasePatch, CaseReply, NewCase};
use crate::channels::thread_routes::visible_thread;
use crate::channels::ChannelsState;

/// Load a channel the identity can see and require `kind = support`.
pub(crate) async fn visible_support_channel(
    state: &ChannelsState,
    identity: &Identity,
    channel_id: &str,
) -> Result<Channel, ChannelsError> {
    let channel = visible_channel(state, identity, channel_id).await?;
    if channel.kind != ChannelKind::Support {
        return Err(ChannelsError::NotFound("support channel"));
    }
    Ok(channel)
}

pub async fn list_cases(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Query(query): Query<CaseListQuery>,
) -> Result<Json<Vec<Case>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_support_channel(&state, &identity, &channel_id).await?;

    let cases = store::list_cases(
        &state.pool,
        &channel_id,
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
    Path(channel_id): Path<String>,
    Json(request): Json<CaseCreateRequest>,
) -> Result<Json<Case>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_support_channel(&state, &identity, &channel_id).await?;

    let (case, event) = store::create_case(
        &state.pool,
        NewCase {
            channel_id: &channel_id,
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

pub async fn channel_stats(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_support_channel(&state, &identity, &channel_id).await?;
    Ok(Json(store::inbox_stats(&state.pool, &channel_id).await?))
}

/// `GET /api/support/files/{token}`: download an attachment via its signed link.
pub async fn download_file(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> Result<Response, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let store = state.secret_store();
    let signed = files::verify_token(&store, &token).ok_or_else(|| {
        ChannelsError::bad_request("invalid_file_token", "attachment link is invalid or expired")
    })?;

    let row: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT channel_id, thread_id FROM channel_messages WHERE id = ?")
            .bind(&signed.m)
            .fetch_optional(&state.pool)
            .await?;
    let (channel_id, thread_id) = row.ok_or(ChannelsError::NotFound("attachment"))?;
    let thread_id = thread_id.ok_or(ChannelsError::NotFound("attachment"))?;
    visible_thread(&state, &identity, &thread_id).await?;

    let connector: Option<(Option<String>,)> =
        sqlx::query_as("SELECT connector_id FROM support_cases WHERE thread_id = ?")
            .bind(&thread_id)
            .fetch_optional(&state.pool)
            .await?;
    let connector_id = connector
        .and_then(|(id,)| id)
        .unwrap_or_else(|| "default".to_string());

    let path = files::path_for(
        &crate::config::CONFIG.data_root,
        &channel_id,
        &connector_id,
        &signed.m,
        &signed.f,
    );
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(_) => return Err(ChannelsError::NotFound("attachment")),
    };

    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime_for(&signed.f))
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    let disposition = format!("inline; filename=\"{}\"", signed.f.replace('"', "_"));
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition)
            .unwrap_or_else(|_| HeaderValue::from_static("inline")),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=600"));
    Ok(response)
}

fn mime_for(filename: &str) -> &'static str {
    let extension = filename.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" | "log" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "json" => "application/json",
        "zip" => "application/zip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/octet-stream",
    }
}
