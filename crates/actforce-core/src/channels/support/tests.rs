//! Route-level tests for support tickets and per-kind settings.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePoolOptions;
use tower::ServiceExt;

use crate::channels::support::store as support_store;
use crate::channels::{router, support, thread_router, ChannelsState};
use crate::database::DbPool;

async fn migrated_pool() -> DbPool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("in-memory sqlite");
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("migrations run");
    pool
}

fn app(pool: DbPool) -> Router {
    let state = ChannelsState::new(pool);
    Router::new()
        .nest("/api/channels", router())
        .nest("/api/threads", thread_router())
        .nest("/api/support", support::router())
        .with_state(state)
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

/// Creating a support channel is just creating a channel: kind + name.
async fn create_inbox(app: &Router, identity: &str) -> String {
    let (status, body) = call(
        app,
        "POST",
        "/api/channels",
        Some(identity),
        Some(json!({ "kind": "support", "name": "售前咨询" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kind"], "support");
    body["id"].as_str().unwrap().to_string()
}

async fn create_case(app: &Router, channel_id: &str, identity: &str) -> String {
    let (status, body) = call(
        app,
        "POST",
        &format!("/api/channels/{channel_id}/support/cases"),
        Some(identity),
        Some(json!({
            "subject": "登录报 500",
            "contact_external_key": "email:foo@example.com",
            "contact_name": "张三",
            "contact_email": "foo@example.com",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "open");
    assert_eq!(body["contact_name"], "张三");
    assert_eq!(body["contact_email"], "foo@example.com");
    body["thread_id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn support_channel_is_created_and_configured_through_the_generic_api() {
    let pool = migrated_pool().await;
    let app = app(pool.clone());
    let inbox = create_inbox(&app, "ui_owner").await;

    let (_, channel) = call(
        &app,
        "GET",
        &format!("/api/channels/{inbox}"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(channel["kind"], "support");
    assert_eq!(channel["settings"], json!({}));
    assert_eq!(channel["agent"], json!({}));
    assert_eq!(channel["appearance"], json!({}));

    // Core settings are patched field-by-field through the generic endpoint.
    let (status, updated) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}/settings"),
        Some("ui_owner"),
        Some(json!({ "thread_silence_minutes": 0 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["settings"]["thread_silence_minutes"], 0);

    // A later patch only touches the fields it mentions.
    let (status, updated) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}/settings"),
        Some("ui_owner"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["settings"]["thread_silence_minutes"], 0);

    let (status, body) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}/settings"),
        Some("ui_owner"),
        Some(json!({ "thread_silence_minutes": -1 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_settings");

    // Agent working principles: prompt + tools + model, patchable with `null`
    // to fall back to defaults.
    let (status, updated) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}/agent"),
        Some("ui_owner"),
        Some(json!({
            "enabled": true,
            "system_prompt": "先查帮助中心，查不到就转人工",
            "tools": ["faq", "history"],
            "max_turns": 6
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["agent"]["system_prompt"], "先查帮助中心，查不到就转人工");
    assert_eq!(updated["agent"]["tools"], json!(["faq", "history"]));

    let (status, updated) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}/agent"),
        Some("ui_owner"),
        Some(json!({ "tools": null, "system_prompt": "只回答问题" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["agent"]["system_prompt"], "只回答问题");
    assert!(updated["agent"].get("tools").is_none());
    assert_eq!(updated["agent"]["enabled"], true);

    let (status, body) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}/agent"),
        Some("ui_owner"),
        Some(json!({ "max_turns": 99 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_agent");

    // Appearance copy lives in its own section.
    let (status, updated) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}/appearance"),
        Some("ui_owner"),
        Some(json!({
            "greeting": "你好，请问有什么可以帮您？",
            "offline_message": "我们会在工作时间回复",
            "locale": "zh-CN"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["appearance"]["locale"], "zh-CN");

    let (status, body) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}/appearance"),
        Some("ui_owner"),
        Some(json!({ "locale": "中文" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_appearance");

    // Sections a kind does not support are rejected, not silently stored.
    let (_, chat) = call(
        &app,
        "POST",
        "/api/channels",
        Some("ui_owner"),
        Some(json!({ "kind": "chat", "name": "闲聊" })),
    )
    .await;
    let chat_id = chat["id"].as_str().unwrap();
    let (status, body) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{chat_id}/agent"),
        Some("ui_owner"),
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_agent");

    // Settings have their own endpoints; the metadata PATCH refuses them.
    let (status, body) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}"),
        Some("ui_owner"),
        Some(json!({ "settings": { "thread_silence_minutes": 5 } })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "use_settings_endpoint");
}

#[tokio::test]
async fn ticket_lifecycle() {
    let pool = migrated_pool().await;
    let app = app(pool.clone());
    let inbox = create_inbox(&app, "ui_owner").await;
    let case_id = create_case(&app, &inbox, "ui_owner").await;

    // Same contact already has an open ticket in this inbox.
    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/channels/{inbox}/support/cases"),
        Some("ui_owner"),
        Some(json!({
            "subject": "第二个问题",
            "contact_external_key": "email:foo@example.com",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "open_case_exists");

    // Inbox timelines are threads-only: the generic channel endpoint refuses.
    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/channels/{inbox}/messages"),
        Some("ui_owner"),
        Some(json!({ "content": "hi" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "use_thread_endpoint");

    // ... and tickets must be answered through the support endpoint.
    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/threads/{case_id}/messages"),
        Some("ui_owner"),
        Some(json!({ "content": "hi" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "use_support_endpoint");

    let (status, message) = call(
        &app,
        "POST",
        &format!("/api/support/cases/{case_id}/messages"),
        Some("ui_owner"),
        Some(json!({ "content": "已经收到，正在排查" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{message}");
    assert_eq!(message["thread_id"], case_id);

    let (status, note) = call(
        &app,
        "POST",
        &format!("/api/support/cases/{case_id}/notes"),
        Some("ui_owner"),
        Some(json!({ "content": "内部备注：怀疑是缓存" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{note}");
    assert_eq!(note["sender_kind"], "system");

    // No connector is bound, so nothing is queued for delivery.
    let outbox: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM outbox")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(outbox.0, 0);

    let (_, messages) = call(
        &app,
        "GET",
        &format!("/api/support/cases/{case_id}/messages"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(messages.as_array().unwrap().len(), 2);

    // Thread messages never leak into the channel timeline.
    let (_, timeline) = call(
        &app,
        "GET",
        &format!("/api/channels/{inbox}/messages"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert!(timeline.as_array().unwrap().is_empty());

    let (status, closed) = call(
        &app,
        "PATCH",
        &format!("/api/support/cases/{case_id}"),
        Some("ui_owner"),
        Some(json!({ "status": "closed" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{closed}");
    assert_eq!(closed["status"], "closed");
    assert_eq!(closed["close_reason"], "manual");
    assert!(!closed["closed_at"].is_null());

    let (_, list) = call(
        &app,
        "GET",
        &format!("/api/channels/{inbox}/support/cases?status=closed"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    let (_, stats) = call(
        &app,
        "GET",
        &format!("/api/channels/{inbox}/support/stats"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(stats["total"], 1);
    assert_eq!(stats["closed"], 1);
    assert_eq!(stats["open"], 0);

    // Reopen.
    let (status, reopened) = call(
        &app,
        "PATCH",
        &format!("/api/support/cases/{case_id}"),
        Some("ui_owner"),
        Some(json!({ "status": "open" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reopened}");
    assert_eq!(reopened["status"], "open");
    assert!(reopened["closed_at"].is_null());
}

#[tokio::test]
async fn reply_uses_bound_connector_for_manual_tickets() {
    let pool = migrated_pool().await;
    let app = app(pool.clone());
    let inbox = create_inbox(&app, "ui_owner").await;
    support_store::insert_connector_for_test(
        &pool,
        "cn1",
        &inbox,
        "email",
        "email:support@example.com",
    )
    .await;

    let case_id = create_case(&app, &inbox, "ui_owner").await;
    assert!(
        support_store::fetch_case(&pool, &case_id)
            .await
            .unwrap()
            .unwrap()
            .connector_id
            .is_none(),
        "manual ticket has no inbound connector yet"
    );

    let (status, message) = call(
        &app,
        "POST",
        &format!("/api/support/cases/{case_id}/messages"),
        Some("ui_owner"),
        Some(json!({ "content": "已收到" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{message}");

    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT message_id, connector_id, state FROM outbox ORDER BY created_at",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, message["id"].as_str().unwrap());
    assert_eq!(rows[0].1, "cn1");
    assert_eq!(rows[0].2, "pending");
}

#[tokio::test]
async fn replies_use_the_channel_outbound_connector_not_the_inbound_one() {
    let pool = migrated_pool().await;
    let app = app(pool.clone());
    let inbox = create_inbox(&app, "ui_owner").await;
    support_store::insert_directional_connector_for_test(
        &pool,
        "cn_in",
        &inbox,
        "email",
        "email:support@example.com",
        "inbound",
    )
    .await;
    support_store::insert_directional_connector_for_test(
        &pool,
        "cn_out",
        &inbox,
        "email",
        "email:support@example.com",
        "outbound",
    )
    .await;

    let case_id = create_case(&app, &inbox, "ui_owner").await;
    sqlx::query("UPDATE support_cases SET connector_id = 'cn_in' WHERE thread_id = ?")
        .bind(&case_id)
        .execute(&pool)
        .await
        .unwrap();

    let (status, message) = call(
        &app,
        "POST",
        &format!("/api/support/cases/{case_id}/messages"),
        Some("ui_owner"),
        Some(json!({ "content": "通过发件邮箱回复" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{message}");

    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT message_id, connector_id FROM outbox")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, message["id"].as_str().unwrap());
    assert_eq!(rows[0].1, "cn_out");
}

#[tokio::test]
async fn support_channel_is_workspace_visible_but_managed_by_owner() {
    let pool = migrated_pool().await;
    let app = app(pool);
    let inbox = create_inbox(&app, "ui_owner").await;

    // Any workspace member can see the channel and its tickets.
    let (status, body) = call(
        &app,
        "GET",
        &format!("/api/channels/{inbox}"),
        Some("ui_other"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(
        &app,
        "GET",
        &format!("/api/channels/{inbox}/support/cases"),
        Some("ui_other"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // ... but only the owner or an admin can change it.
    let (status, body) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}/settings"),
        Some("ui_other"),
        Some(json!({ "thread_silence_minutes": 0 })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn support_migration_round_trips() {
    let pool = migrated_pool().await;
    sqlx::raw_sql(include_str!("../../../migrations/0008_channel_connectors.down.sql"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../../migrations/0007_support.down.sql"))
        .execute(&pool)
        .await
        .unwrap();

    let tables: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN \
         ('connectors', 'external_contacts', 'support_cases', 'outbox')",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(tables.is_empty());

    let columns: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM pragma_table_info('channel_messages') WHERE name = 'external_id'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(columns.is_empty());

    sqlx::raw_sql(include_str!("../../../migrations/0007_support.up.sql"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../../migrations/0008_channel_connectors.up.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let connectors: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM connectors")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(connectors.0, 0);
    let columns: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM pragma_table_info('channel_messages') WHERE name = 'external_id'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(columns.len(), 1);
}
