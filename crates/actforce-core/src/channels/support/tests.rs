//! Route-level tests for support inboxes and tickets.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePoolOptions;
use tower::ServiceExt;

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

async fn create_inbox(app: &Router, identity: &str) -> String {
    let (status, body) = call(
        app,
        "POST",
        "/api/support/inboxes",
        Some(identity),
        Some(json!({ "name": "售前咨询" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["auto_reply"], "all");
    assert_eq!(body["thread_silence_minutes"], 60480);
    assert!(!body["public_key"].as_str().unwrap().is_empty());
    body["channel_id"].as_str().unwrap().to_string()
}

async fn create_case(app: &Router, inbox: &str, identity: &str) -> String {
    let (status, body) = call(
        app,
        "POST",
        &format!("/api/support/inboxes/{inbox}/cases"),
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
async fn inbox_and_case_lifecycle() {
    let pool = migrated_pool().await;
    let app = app(pool.clone());
    let inbox = create_inbox(&app, "ui_owner").await;

    // The inbox is a support channel with settings stored in channels.settings.
    let (_, channel) = call(
        &app,
        "GET",
        &format!("/api/channels/{inbox}"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(channel["kind"], "support");
    assert_eq!(channel["settings"]["thread_silence_minutes"], 60480);
    assert!(!channel["settings"]["public_key"].as_str().unwrap().is_empty());

    // Settings are managed through the support endpoint, not the generic one.
    let (status, body) = call(
        &app,
        "PATCH",
        &format!("/api/channels/{inbox}"),
        Some("ui_owner"),
        Some(json!({ "settings": { "auto_reply": "off" } })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "use_support_endpoint");

    let (status, updated) = call(
        &app,
        "PATCH",
        &format!("/api/support/inboxes/{inbox}"),
        Some("ui_owner"),
        Some(json!({ "thread_silence_minutes": 0, "auto_reply": "off" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["thread_silence_minutes"], 0);
    assert_eq!(updated["auto_reply"], "off");

    let (status, body) = call(
        &app,
        "PATCH",
        &format!("/api/support/inboxes/{inbox}"),
        Some("ui_owner"),
        Some(json!({ "thread_silence_minutes": -1 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_settings");

    let case_id = create_case(&app, &inbox, "ui_owner").await;

    // Same contact already has an open ticket in this inbox.
    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/support/inboxes/{inbox}/cases"),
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

    // Thread messages never leak into the inbox timeline.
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
        &format!("/api/support/inboxes/{inbox}/cases?status=closed"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    let (_, stats) = call(
        &app,
        "GET",
        &format!("/api/support/inboxes/{inbox}/stats"),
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
async fn reply_enqueues_outbox_when_a_connector_is_bound() {
    let pool = migrated_pool().await;
    let app = app(pool.clone());
    let inbox = create_inbox(&app, "ui_owner").await;

    let now = crate::channels::store::now_iso();
    sqlx::query(
        r#"
        INSERT INTO connectors
            (id, channel_id, provider, account_key, display_name, config, secrets, status,
             created_at, updated_at)
        VALUES ('cn1', ?, 'email', 'email:support@example.com', '客服邮箱', '{}', '{}',
                'pending', ?, ?)
        "#,
    )
    .bind(&inbox)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let (status, case) = call(
        &app,
        "POST",
        &format!("/api/support/inboxes/{inbox}/cases"),
        Some("ui_owner"),
        Some(json!({
            "subject": "带连接器的工单",
            "contact_external_key": "email:bar@example.com",
            "contact_email": "bar@example.com",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{case}");
    let case_id = case["thread_id"].as_str().unwrap().to_string();
    sqlx::query("UPDATE support_cases SET connector_id = 'cn1' WHERE thread_id = ?")
        .bind(&case_id)
        .execute(&pool)
        .await
        .unwrap();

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
async fn inbox_is_workspace_visible_but_managed_by_owner() {
    let pool = migrated_pool().await;
    let app = app(pool);
    let inbox = create_inbox(&app, "ui_owner").await;

    // Any workspace member can see the inbox and its tickets.
    let (status, body) = call(
        &app,
        "GET",
        &format!("/api/support/inboxes/{inbox}"),
        Some("ui_other"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, list) = call(&app, "GET", "/api/support/inboxes", Some("ui_other"), None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    // ... but only the owner or an admin can change it.
    let (status, body) = call(
        &app,
        "PATCH",
        &format!("/api/support/inboxes/{inbox}"),
        Some("ui_other"),
        Some(json!({ "name": "改名" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn generic_channel_api_cannot_create_a_support_inbox() {
    let pool = migrated_pool().await;
    let app = app(pool);

    let (status, body) = call(
        &app,
        "POST",
        "/api/channels",
        Some("ui_owner"),
        Some(json!({ "name": "inbox", "kind": "support" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "use_support_endpoint");
}

#[tokio::test]
async fn support_migration_round_trips() {
    let pool = migrated_pool().await;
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
