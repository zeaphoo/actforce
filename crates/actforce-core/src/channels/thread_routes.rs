//! HTTP surface for threads: create (standalone or from a message), list, read,
//! update, delete, and message read/write inside a thread.
//!
//! Visibility and permissions are decided here, not in the store: a thread is
//! visible when its channel is visible, plus the private-thread member check.
//! This is the seam support/ticketing will replace later (inbox agents see all
//! tickets, an assignee sees only their own).

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::channels::error::ChannelsError;
use crate::channels::kinds;
use crate::channels::models::{
    Channel, ChannelKind, ChannelMessage, MessageCreateRequest, MessagesQuery, SenderKind, Thread,
};
use crate::channels::routes::{
    broadcast_event, resolve_identity, validate_message_payload, visible_channel, Identity,
};
use crate::channels::store::{self, MessageScope, NewMessage};
use crate::channels::threads::{self, NewThread, ThreadUpdate};
use crate::channels::ChannelsState;

const MAX_THREAD_NAME_CHARS: usize = 100;
const MAX_THREAD_SETTINGS_BYTES: usize = 8 * 1024;

#[derive(Debug, Deserialize)]
pub struct ThreadListQuery {
    include_archived: Option<String>,
    before: Option<String>,
    limit: Option<u32>,
}

impl ThreadListQuery {
    fn include_archived(&self) -> bool {
        matches!(
            self.include_archived.as_deref(),
            Some("1" | "true" | "yes" | "on")
        )
    }
}

#[derive(Debug, Deserialize)]
pub struct ThreadCreateRequest {
    pub name: Option<String>,
    pub is_private: Option<bool>,
    pub auto_archive_duration: Option<i64>,
    pub settings: Option<Value>,
    /// Ignored by `create_from_message`, which takes the id from the path.
    pub root_message_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ThreadUpdateRequest {
    pub name: Option<String>,
    pub archived: Option<bool>,
    pub locked: Option<bool>,
    pub auto_archive_duration: Option<i64>,
    pub settings: Option<Value>,
}

fn require_thread_manager(
    thread: &Thread,
    channel: &Channel,
    identity: &Identity,
) -> Result<(), ChannelsError> {
    if thread.owner_identity_id == identity.id
        || channel.owner_identity_id == identity.id
        || identity.is_admin
    {
        Ok(())
    } else {
        Err(ChannelsError::Forbidden)
    }
}

/// Load a thread the identity may see. A thread outside the visibility set is
/// reported as 404 so its existence does not leak.
pub async fn visible_thread(
    state: &ChannelsState,
    identity: &Identity,
    thread_id: &str,
) -> Result<(Thread, Channel), ChannelsError> {
    let thread = threads::get_thread(&state.pool, thread_id)
        .await?
        .ok_or(ChannelsError::NotFound("thread"))?;

    // The thread predicate decides first: a support assignee can see their
    // ticket even though the inbox itself is hidden from them.
    let allowed = state
        .thread_visibility
        .allows(&state.pool, &identity.id, identity.is_admin, &thread.id)
        .await
        .map_err(|error| ChannelsError::internal(error.to_string()))?;
    if !allowed {
        return Err(ChannelsError::NotFound("thread"));
    }

    let channel = store::get_channel(&state.pool, &thread.channel_id)
        .await?
        .ok_or(ChannelsError::NotFound("channel"))?;
    // Work-channel threads (including read-only execution records) inherit the
    // channel's participant visibility. Non-work channels are unaffected.
    if !crate::channels::work::can_view_channel(
        &state.pool,
        &channel,
        &identity.id,
        identity.is_admin,
    )
    .await?
    {
        return Err(ChannelsError::NotFound("thread"));
    }
    Ok((thread, channel))
}

fn validate_settings(settings: Value) -> Result<Value, ChannelsError> {
    if !settings.is_object() {
        return Err(ChannelsError::bad_request(
            "invalid_settings",
            "thread settings must be a JSON object",
        ));
    }
    let encoded = settings.to_string();
    if encoded.len() > MAX_THREAD_SETTINGS_BYTES {
        return Err(ChannelsError::bad_request(
            "invalid_settings",
            "thread settings are too large",
        ));
    }
    Ok(settings)
}

async fn create_thread(
    state: &ChannelsState,
    identity: &Identity,
    channel: &Channel,
    request: ThreadCreateRequest,
    root_message_id: Option<String>,
) -> Result<Thread, ChannelsError> {
    if channel.kind == ChannelKind::Work {
        return Err(ChannelsError::bad_request(
            "work_threads_read_only",
            "work channels only allow system-created execution record threads",
        ));
    }
    let is_private = request.is_private.unwrap_or(false);
    let supported = if is_private {
        kinds::allows_private_threads(channel.kind)
    } else {
        kinds::allows_public_threads(channel.kind)
    };
    if !supported {
        return Err(ChannelsError::bad_request(
            "threads_not_supported",
            "this channel kind does not support that thread kind",
        ));
    }

    let name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(name) = name {
        if name.chars().count() > MAX_THREAD_NAME_CHARS {
            return Err(ChannelsError::bad_request(
                "invalid_name",
                "thread name is too long",
            ));
        }
    }

    let settings = match request.settings {
        Some(settings) => validate_settings(settings)?,
        None => json!({}),
    };
    let root_message_id = root_message_id.or(request.root_message_id);

    let (thread, event) = threads::create_thread(
        &state.pool,
        NewThread {
            channel_id: &channel.id,
            root_message_id: root_message_id.as_deref(),
            owner_identity_id: &identity.id,
            name,
            is_private,
            locked: false,
            auto_archive_duration: request
                .auto_archive_duration
                .unwrap_or(kinds::DEFAULT_AUTO_ARCHIVE_MINUTES),
            settings,
        },
    )
    .await?;

    if thread.is_private {
        threads::add_member(&state.pool, &thread.id, &identity.id).await?;
    }
    broadcast_event(state, &event);
    Ok(thread)
}

pub async fn list(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Query(query): Query<ThreadListQuery>,
) -> Result<Json<Vec<Thread>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_channel(&state, &identity, &channel_id).await?;

    let threads = threads::list_threads(
        &state.pool,
        &channel_id,
        query.include_archived(),
        query.before.as_deref(),
        query.limit.unwrap_or(50),
    )
    .await?;
    Ok(Json(threads))
}

pub async fn create(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Json(request): Json<ThreadCreateRequest>,
) -> Result<Json<Thread>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &channel_id).await?;
    if channel.kind == crate::channels::models::ChannelKind::Support {
        return Err(ChannelsError::bad_request(
            "use_support_endpoint",
            "support tickets are created through /api/channels/{id}/support/cases",
        ));
    }
    let thread = create_thread(&state, &identity, &channel, request, None).await?;
    Ok(Json(thread))
}

pub async fn create_from_message(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path((channel_id, message_id)): Path<(String, String)>,
    Json(request): Json<ThreadCreateRequest>,
) -> Result<Json<Thread>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let channel = visible_channel(&state, &identity, &channel_id).await?;
    let thread =
        create_thread(&state, &identity, &channel, request, Some(message_id)).await?;
    Ok(Json(thread))
}

pub async fn get(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
) -> Result<Json<Thread>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let (thread, _channel) = visible_thread(&state, &identity, &thread_id).await?;
    Ok(Json(thread))
}

pub async fn update(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
    Json(request): Json<ThreadUpdateRequest>,
) -> Result<Json<Thread>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let (thread, channel) = visible_thread(&state, &identity, &thread_id).await?;
    require_thread_manager(&thread, &channel, &identity)?;

    let has_work_execution = thread
        .settings
        .get(crate::channels::work::records::WORK_EXECUTION_SETTINGS_KEY)
        .is_some_and(|value| !value.is_null());
    if has_work_execution {
        if request.settings.is_some() {
            return Err(ChannelsError::bad_request(
                "work_execution_readonly",
                "execution record settings are read-only",
            ));
        }
        if request.locked == Some(false) {
            return Err(ChannelsError::bad_request(
                "work_execution_readonly",
                "execution record threads cannot be unlocked",
            ));
        }
    }
    if let Some(settings) = request.settings.as_ref() {
        if settings
            .get(crate::channels::work::records::WORK_EXECUTION_SETTINGS_KEY)
            .is_some()
        {
            return Err(ChannelsError::bad_request(
                "work_execution_readonly",
                "work_execution metadata is reserved",
            ));
        }
    }

    let name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(name) = name {
        if name.chars().count() > MAX_THREAD_NAME_CHARS {
            return Err(ChannelsError::bad_request(
                "invalid_name",
                "thread name is too long",
            ));
        }
    }
    let settings = match request.settings {
        Some(settings) => Some(validate_settings(settings)?),
        None => None,
    };

    let (thread, event) = threads::update_thread(
        &state.pool,
        &thread_id,
        ThreadUpdate {
            name,
            archived: request.archived,
            locked: request.locked,
            auto_archive_duration: request.auto_archive_duration,
            settings,
        },
    )
    .await?;
    broadcast_event(&state, &event);
    Ok(Json(thread))
}

pub async fn remove(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let (thread, channel) = visible_thread(&state, &identity, &thread_id).await?;
    require_thread_manager(&thread, &channel, &identity)?;

    if let Some(event) = threads::delete_thread(&state.pool, &thread_id).await? {
        broadcast_event(&state, &event);
    }
    Ok(Json(json!({ "id": thread_id })))
}

pub async fn list_messages(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<Vec<ChannelMessage>>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_thread(&state, &identity, &thread_id).await?;

    if query.before.is_some() && query.after.is_some() {
        return Err(ChannelsError::bad_request(
            "invalid_cursor",
            "before and after are mutually exclusive",
        ));
    }

    let messages = store::list_messages(
        &state.pool,
        MessageScope::Thread(&thread_id),
        query.before.as_deref(),
        query.after.as_deref(),
        query.limit.unwrap_or(50),
    )
    .await?;
    Ok(Json(messages))
}

/// `POST /api/threads/{id}/read` — advance this thread's cursor.
pub async fn mark_read(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
    Json(request): Json<crate::channels::routes::ReadRequest>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    visible_thread(&state, &identity, &thread_id).await?;

    let sort_key = store::mark_read(
        &state.pool,
        &identity.id,
        MessageScope::Thread(&thread_id),
        request.last_message_id.as_deref(),
    )
    .await?;
    Ok(Json(json!({ "last_sort_key": sort_key })))
}

pub async fn create_message(
    State(state): State<ChannelsState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
    Json(request): Json<MessageCreateRequest>,
) -> Result<Json<ChannelMessage>, ChannelsError> {
    let identity = resolve_identity(&state.pool, &headers).await?;
    let (thread, channel) = visible_thread(&state, &identity, &thread_id).await?;
    if channel.kind == ChannelKind::Work
        || thread
            .settings
            .get(crate::channels::work::records::WORK_EXECUTION_SETTINGS_KEY)
            .is_some_and(|value| !value.is_null())
    {
        return Err(ChannelsError::bad_request(
            "work_thread_read_only",
            "execution record threads are read-only",
        ));
    }
    if channel.kind == crate::channels::models::ChannelKind::Support {
        return Err(ChannelsError::bad_request(
            "use_support_endpoint",
            "support tickets are replied to through /api/support/cases/{id}/messages",
        ));
    }

    if thread.locked {
        return Err(ChannelsError::conflict(
            "thread_locked",
            "this thread is locked",
        ));
    }
    validate_message_payload(&request)?;

    if let Some(reference_id) = request.reference_id.as_deref() {
        match store::get_message(&state.pool, &thread.channel_id, reference_id).await? {
            Some(reference) if reference.thread_id.as_deref() == Some(thread_id.as_str()) => {}
            _ => {
                return Err(ChannelsError::bad_request(
                    "invalid_reference",
                    "reference_id does not point at a message in this thread",
                ))
            }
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
            channel_id: &thread.channel_id,
            thread_id: Some(&thread_id),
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
        },
    )
    .await?;

    if let Some(event) = event {
        broadcast_event(&state, &event);
    }

    // A message wakes an archived thread, unless it is locked (checked above).
    if thread.archived {
        let (_, event) = threads::update_thread(
            &state.pool,
            &thread_id,
            ThreadUpdate {
                archived: Some(false),
                ..Default::default()
            },
        )
        .await?;
        broadcast_event(&state, &event);
    }

    Ok(Json(message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::Router;
    use serde_json::json;
    use tower::ServiceExt;

    use crate::channels::models::ChannelKind;
    use crate::database::DbPool;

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
        sqlx::query(
            "INSERT INTO user_identities (id) VALUES ('ui_alice'), ('ui_bob')",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool
    }

    fn app(pool: DbPool) -> Router {
        Router::new()
            .nest("/api/channels", crate::channels::router())
            .nest("/api/threads", crate::channels::thread_router())
            .with_state(ChannelsState::new(pool))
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
                .body(Body::from(body.to_string())),
            None => builder.body(Body::empty()),
        }
        .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }

    async fn chat_channel(app: &Router) -> String {
        let (status, body) = call(
            app,
            "POST",
            "/api/channels",
            Some("ui_alice"),
            Some(json!({"name": "产品讨论"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["kind"], "chat");
        body["id"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn thread_crud_and_messages() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let channel = chat_channel(&app).await;

        let (status, thread) = call(
            &app,
            "POST",
            &format!("/api/channels/{channel}/threads"),
            Some("ui_alice"),
            Some(json!({"name": "排查 500"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{thread}");
        let thread_id = thread["id"].as_str().unwrap().to_string();
        assert_eq!(thread["channel_id"], channel);
        assert_eq!(thread["message_count"], 0);

        let (status, listing) = call(
            &app,
            "GET",
            &format!("/api/channels/{channel}/threads"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listing.as_array().unwrap().len(), 1);

        let (status, message) = call(
            &app,
            "POST",
            &format!("/api/threads/{thread_id}/messages"),
            Some("ui_alice"),
            Some(json!({"content": "开始排查"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{message}");
        assert_eq!(message["thread_id"], thread_id);
        assert_eq!(message["sender_kind"], "user");

        // Thread messages must not leak into the channel timeline.
        let (_, timeline) = call(
            &app,
            "GET",
            &format!("/api/channels/{channel}/messages"),
            Some("ui_alice"),
            None,
        )
        .await;
        assert_eq!(timeline.as_array().unwrap().len(), 0);

        let (_, messages) = call(
            &app,
            "GET",
            &format!("/api/threads/{thread_id}/messages"),
            Some("ui_alice"),
            None,
        )
        .await;
        assert_eq!(messages.as_array().unwrap().len(), 1);

        let (status, updated) = call(
            &app,
            "PATCH",
            &format!("/api/threads/{thread_id}"),
            Some("ui_alice"),
            Some(json!({"name": "已定位", "locked": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["name"], "已定位");
        assert!(updated["locked"].as_bool().unwrap());

        let (status, body) = call(
            &app,
            "POST",
            &format!("/api/threads/{thread_id}/messages"),
            Some("ui_alice"),
            Some(json!({"content": "还能发吗"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "thread_locked");
    }

    #[tokio::test]
    async fn thread_from_message_and_duplicate_is_a_conflict() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let channel = chat_channel(&app).await;

        let (_, message) = call(
            &app,
            "POST",
            &format!("/api/channels/{channel}/messages"),
            Some("ui_alice"),
            Some(json!({"content": "这个怎么解决"})),
        )
        .await;
        let message_id = message["id"].as_str().unwrap().to_string();

        let (status, thread) = call(
            &app,
            "POST",
            &format!("/api/channels/{channel}/messages/{message_id}/thread"),
            Some("ui_alice"),
            Some(json!({"name": "讨论"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{thread}");
        assert_eq!(thread["root_message_id"], message_id);

        let (status, body) = call(
            &app,
            "POST",
            &format!("/api/channels/{channel}/messages/{message_id}/thread"),
            Some("ui_alice"),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "thread_exists");

        // The root message stays on the timeline.
        let (_, timeline) = call(
            &app,
            "GET",
            &format!("/api/channels/{channel}/messages"),
            Some("ui_alice"),
            None,
        )
        .await;
        assert_eq!(timeline.as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn private_threads_are_hidden_from_non_members() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let channel = chat_channel(&app).await;

        let (status, thread) = call(
            &app,
            "POST",
            &format!("/api/channels/{channel}/threads"),
            Some("ui_alice"),
            Some(json!({"name": "私密", "is_private": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{thread}");
        let thread_id = thread["id"].as_str().unwrap().to_string();

        let (status, _) = call(
            &app,
            "GET",
            &format!("/api/threads/{thread_id}"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, _) = call(
            &app,
            "GET",
            &format!("/api/threads/{thread_id}"),
            Some("ui_alice"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn non_owner_cannot_rename_or_delete() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let channel = chat_channel(&app).await;

        let (_, thread) = call(
            &app,
            "POST",
            &format!("/api/channels/{channel}/threads"),
            Some("ui_alice"),
            Some(json!({"name": "t"})),
        )
        .await;
        let thread_id = thread["id"].as_str().unwrap().to_string();

        let (status, body) = call(
            &app,
            "PATCH",
            &format!("/api/threads/{thread_id}"),
            Some("ui_bob"),
            Some(json!({"name": "hijack"})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

        let (status, _) = call(
            &app,
            "DELETE",
            &format!("/api/threads/{thread_id}"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn category_rejects_channel_messages_but_keeps_name_rules() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let (_, channel) = call(
            &app,
            "POST",
            "/api/channels",
            Some("ui_alice"),
            Some(json!({"name": "分组", "kind": ChannelKind::Category.as_str()})),
        )
        .await;
        let channel_id = channel["id"].as_str().unwrap().to_string();

        let (status, body) = call(
            &app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_alice"),
            Some(json!({"content": "hi"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "not_a_message_channel");

        let (status, body) = call(
            &app,
            "POST",
            &format!("/api/channels/{channel_id}/threads"),
            Some("ui_alice"),
            Some(json!({"name": "nope"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "threads_not_supported");
    }
}
