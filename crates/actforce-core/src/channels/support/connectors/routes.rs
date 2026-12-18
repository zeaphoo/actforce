//! Connector REST surface.
//!
//! Connectors hold global credentials (`/api/connectors`). Channels bind to them
//! through `/api/channels/{channel_id}/connectors`, so one connector can be
//! reused by several channels.

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use serde_json::{json, Value};

use crate::channels::error::ChannelsError;
use crate::channels::models::Channel;
use crate::channels::routes::{require_owner_or_admin, resolve_identity, visible_channel, Identity};
use crate::channels::support::connectors::models::{
    Connector, ConnectorBindRequest, ConnectorCreateRequest, ConnectorUpdateRequest,
};
use crate::channels::support::connectors::{store, TestReport};
use crate::channels::ChannelsState;

async fn managed_channel(
    state: &ChannelsState,
    identity: &Identity,
    channel_id: &str,
) -> Result<Channel, ChannelsError> {
    let channel = visible_channel(state, identity, channel_id).await?;
    require_owner_or_admin(&channel, identity)?;
    Ok(channel)
}

// ---------------------------------------------------------------------------
// Global connectors
// ---------------------------------------------------------------------------

pub async fn list_connectors(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Connector>>, ChannelsError> {
    resolve_identity(&state.pool, &headers).await?;
    let store_handle = state.secret_store();
    Ok(Json(store::list(&state.pool, &store_handle).await?))
}

pub async fn create_connector(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Json(request): Json<ConnectorCreateRequest>,
) -> Result<Json<Connector>, ChannelsError> {
    resolve_identity(&state.pool, &headers).await?;
    let connector = store::create(
        &state.pool,
        &request,
        &state.connectors,
        &state.secret_store(),
    )
    .await?;
    Ok(Json(connector))
}

pub async fn get_connector(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(connector_id): Path<String>,
) -> Result<Json<Connector>, ChannelsError> {
    resolve_identity(&state.pool, &headers).await?;
    let connector = store::get(&state.pool, &connector_id, &state.secret_store())
        .await?
        .ok_or(ChannelsError::NotFound("connector"))?;
    Ok(Json(connector))
}

pub async fn update_connector(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(connector_id): Path<String>,
    Json(request): Json<ConnectorUpdateRequest>,
) -> Result<Json<Connector>, ChannelsError> {
    resolve_identity(&state.pool, &headers).await?;
    let updated = store::update(
        &state.pool,
        &connector_id,
        &request,
        &state.connectors,
        &state.secret_store(),
    )
    .await?
    .ok_or(ChannelsError::NotFound("connector"))?;
    Ok(Json(updated))
}

pub async fn delete_connector(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(connector_id): Path<String>,
) -> Result<Json<Value>, ChannelsError> {
    resolve_identity(&state.pool, &headers).await?;
    if !store::delete(&state.pool, &connector_id).await? {
        return Err(ChannelsError::NotFound("connector"));
    }
    Ok(Json(json!({ "id": connector_id })))
}

pub async fn test_connector(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(connector_id): Path<String>,
) -> Result<Json<TestReport>, ChannelsError> {
    resolve_identity(&state.pool, &headers).await?;
    let report = store::run_test(
        &state.pool,
        &connector_id,
        &state.connectors,
        &state.secret_store(),
    )
    .await?;
    Ok(Json(report))
}

pub async fn rotate_connector_secret(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(connector_id): Path<String>,
) -> Result<Json<Connector>, ChannelsError> {
    resolve_identity(&state.pool, &headers).await?;
    let rotated = store::rotate_secret(&state.pool, &connector_id, &state.secret_store())
        .await?
        .ok_or(ChannelsError::NotFound("connector"))?;
    Ok(Json(rotated))
}

// ---------------------------------------------------------------------------
// Channel bindings
// ---------------------------------------------------------------------------

pub async fn list_channel_connectors(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
) -> Result<Json<Vec<Connector>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_channel(&state, &identity, &channel_id).await?;
    let store_handle = state.secret_store();
    Ok(Json(
        store::list_for_channel(&state.pool, &channel_id, &store_handle).await?,
    ))
}

pub async fn bind_connector(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Json(request): Json<ConnectorBindRequest>,
) -> Result<Json<Vec<Connector>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    managed_channel(&state, &identity, &channel_id).await?;
    let connector_id = request.connector_id.trim();
    if connector_id.is_empty() {
        return Err(ChannelsError::bad_request(
            "invalid_connector",
            "connector_id is required",
        ));
    }
    store::bind_connector(&state.pool, &channel_id, connector_id, request.replace).await?;
    let store_handle = state.secret_store();
    Ok(Json(
        store::list_for_channel(&state.pool, &channel_id, &store_handle).await?,
    ))
}

pub async fn unbind_connector(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path((channel_id, connector_id)): Path<(String, String)>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    managed_channel(&state, &identity, &channel_id).await?;
    if !store::unbind(&state.pool, &channel_id, &connector_id).await? {
        return Err(ChannelsError::NotFound("binding"));
    }
    Ok(Json(json!({ "connector_id": connector_id })))
}
