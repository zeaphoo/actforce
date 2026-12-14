//! Route-level tests for support inboxes and tickets.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePoolOptions;
use tower::ServiceExt;

use crate::channels::support::visibility::{SupportThreadVisibility, SupportVisible};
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
    let state = ChannelsState::new(pool)
        .with_channel_visibility(Arc::new(SupportVisible))
        .with_thread_visibility(Arc::new(SupportThreadVisibility));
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
    assert_eq!(body["auto_reply"], "faq_only");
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
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "open");
    assert_eq!(body["contact_name"], "张三");
    body["thread_id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn inbox_and_case_lifecycle() {
    let pool = migrated_pool().await;
    let app = app(pool.clone());
    let inbox = create_inbox(&app, "ui_agent").await;

    // The creator becomes an agent; the inbox is a support channel.
    let (_, channel) = call(
        &app,
        "GET",
        &format!("/api/channels/{inbox}"),
        Some("ui_agent"),
        None,
    )
    .await;
    assert_eq!(channel["kind"], "support");

    // A non-agent cannot see the inbox at all.
    let (status, _) = call(
        &app,
        "GET",
        &format!("/api/support/inboxes/{inbox}"),
        Some("ui_other"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, list) = call(&app, "GET", "/api/support/inboxes", Some("ui_other"), None).await;
    assert!(list.as_array().unwrap().is_empty());

    let case_id = create_case(&app, &inbox, "ui_agent").await;

    // Inbox timelines are threads-only: the generic channel endpoint refuses.
    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/channels/{inbox}/messages"),
        Some("ui_agent"),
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
        Some("ui_agent"),
        Some(json!({ "content": "hi" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "use_support_endpoint");

    let (status, message) = call(
        &app,
        "POST",
        &format!("/api/support/cases/{case_id}/messages"),
        Some("ui_agent"),
        Some(json!({ "content": "已经收到，正在排查" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{message}");
    assert_eq!(message["thread_id"], case_id);

    let (status, note) = call(
        &app,
        "POST",
        &format!("/api/support/cases/{case_id}/notes"),
        Some("ui_agent"),
        Some(json!({ "content": "内部备注：怀疑是缓存" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{note}");
    assert_eq!(note["sender_kind"], "system");

    // No connector is bound, so nothing is queued for delivery.
    let outbox: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM support_outbox")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(outbox.0, 0);

    let (_, messages) = call(
        &app,
        "GET",
        &format!("/api/support/cases/{case_id}/messages"),
        Some("ui_agent"),
        None,
    )
    .await;
    assert_eq!(messages.as_array().unwrap().len(), 2);

    // Thread messages never leak into the inbox timeline.
    let (_, timeline) = call(
        &app,
        "GET",
        &format!("/api/channels/{inbox}/messages"),
        Some("ui_agent"),
        None,
    )
    .await;
    assert!(timeline.as_array().unwrap().is_empty());

    let (status, updated) = call(
        &app,
        "PATCH",
        &format!("/api/support/cases/{case_id}"),
        Some("ui_agent"),
        Some(json!({ "status": "resolved", "priority": "high" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["status"], "resolved");
    assert!(!updated["resolved_at"].is_null());

    let (_, list) = call(
        &app,
        "GET",
        &format!("/api/support/inboxes/{inbox}/cases?status=resolved"),
        Some("ui_agent"),
        None,
    )
    .await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    let (_, stats) = call(
        &app,
        "GET",
        &format!("/api/support/inboxes/{inbox}/stats"),
        Some("ui_agent"),
        None,
    )
    .await;
    assert_eq!(stats["total"], 1);
    assert_eq!(stats["resolved"], 1);
}

#[tokio::test]
async fn assignee_sees_their_case_but_not_the_inbox() {
    let pool = migrated_pool().await;
    let app = app(pool);
    let inbox = create_inbox(&app, "ui_agent").await;

    let (status, case) = call(
        &app,
        "POST",
        &format!("/api/support/inboxes/{inbox}/cases"),
        Some("ui_agent"),
        Some(json!({ "subject": "退款", "assignee_identity_id": "ui_bob" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{case}");
    let case_id = case["thread_id"].as_str().unwrap().to_string();

    // The assignee can read and reply to the ticket...
    let (status, _) = call(
        &app,
        "GET",
        &format!("/api/support/cases/{case_id}"),
        Some("ui_bob"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        "POST",
        &format!("/api/support/cases/{case_id}/messages"),
        Some("ui_bob"),
        Some(json!({ "content": "我来处理" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // ... but the inbox itself stays hidden (not an agent).
    let (status, _) = call(
        &app,
        "GET",
        &format!("/api/support/inboxes/{inbox}"),
        Some("ui_bob"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "GET",
        &format!("/api/support/inboxes/{inbox}/cases"),
        Some("ui_bob"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn generic_channel_api_cannot_create_a_support_inbox() {
    let pool = migrated_pool().await;
    let app = app(pool);

    let (status, body) = call(
        &app,
        "POST",
        "/api/channels",
        Some("ui_agent"),
        Some(json!({ "name": "inbox", "kind": "support" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "use_support_endpoint");
}

#[tokio::test]
async fn non_agent_cannot_create_cases() {
    let pool = migrated_pool().await;
    let app = app(pool);
    let inbox = create_inbox(&app, "ui_agent").await;

    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/support/inboxes/{inbox}/cases"),
        Some("ui_other"),
        Some(json!({ "subject": "spam" })),
    )
    .await;
    // Invisible inbox is reported as 404, never 403, so existence does not leak.
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn support_migration_round_trips() {
    let pool = migrated_pool().await;
    sqlx::raw_sql(include_str!("../../../migrations/0007_support.down.sql"))
        .execute(&pool)
        .await
        .unwrap();

    let tables: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'support_%'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(tables.is_empty());

    sqlx::raw_sql(include_str!("../../../migrations/0007_support.up.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let inboxes: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM support_inboxes")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(inboxes.0, 0);
}
