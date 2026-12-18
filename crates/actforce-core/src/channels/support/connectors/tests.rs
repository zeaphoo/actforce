//! Connector REST tests: CRUD, credential encryption, redaction, permissions.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePoolOptions;
use tower::ServiceExt;

use crate::channels::models::ChannelKind;
use crate::channels::store::{self as channels_store, NewChannel};
use crate::channels::support::connectors::crypto::SecretStore;
use crate::channels::support::connectors::email::EmailConnector;
use crate::channels::support::connectors::mock::MockConnector;
use crate::channels::support::connectors::{self, store as connector_store, Registry};
use crate::channels::support::store as support_store;
use crate::channels::support;
use crate::channels::{router as channels_router, ChannelsState};
use crate::database::DbPool;

const KEY: [u8; 32] = [7u8; 32];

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

fn test_state(pool: DbPool) -> ChannelsState {
    ChannelsState::new(pool)
        .with_connectors(Arc::new(
            Registry::new()
                .register(Arc::new(EmailConnector::new()))
                .register(Arc::new(MockConnector::new())),
        ))
        .with_secret_store(Arc::new(SecretStore::from_key_bytes(KEY)))
}

fn app(state: ChannelsState) -> Router {
    Router::new()
        .nest("/api/channels", channels_router())
        .nest("/api/support", support::router())
        .nest("/api/connectors", connectors::router())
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

async fn setup_inbox(state: &ChannelsState) -> String {
    support_store::create_support_channel_for_test(&state.pool, "售前咨询").await
}

fn email_config() -> Value {
    json!({
        "imap_host": "imap.example.com",
        "smtp_host": "smtp.example.com",
        "username": "support@example.com",
        "from_address": "Support@Example.com",
    })
}

fn email_secrets() -> Value {
    json!({ "imap_password": "imap-secret", "smtp_password": "smtp-secret" })
}

#[tokio::test]
async fn email_connector_lifecycle_encrypts_and_redacts() {
    let pool = migrated_pool().await;
    let state = test_state(pool.clone());
    let app = app(state.clone());
    let inbox = setup_inbox(&state).await;

    let (status, created) = call(
        &app,
        "POST",
        &format!("/api/connectors"),
        Some("ui_owner"),
        Some(json!({
            "provider": "email",
            "display_name": "客服邮箱",
            "config": email_config(),
            "secrets": email_secrets(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["provider"], "email");
    assert_eq!(created["account_key"], "email:support@example.com");
    assert_eq!(created["status"], "pending");
    assert_eq!(created["secrets"]["imap_password"], "***");
    assert_eq!(created["secrets"]["smtp_password"], "***");
    assert_eq!(created["config"]["imap_host"], "imap.example.com");
    let connector_id = created["id"].as_str().unwrap().to_string();

    // Bind the global connector to the support channel.
    let (status, bound) = call(
        &app,
        "POST",
        &format!("/api/channels/{inbox}/connectors"),
        Some("ui_owner"),
        Some(json!({ "connector_id": connector_id })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{bound}");
    assert_eq!(bound.as_array().unwrap().len(), 1);

    // Ciphertext in the database, never plaintext.
    let stored: (String,) = sqlx::query_as("SELECT secrets FROM connectors WHERE id = ?")
        .bind(&connector_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(stored.0.starts_with("v1:"), "{stored:?}");
    assert!(!stored.0.contains("smtp-secret"));

    // Update without secrets keeps the stored passwords.
    let (status, updated) = call(
        &app,
        "PATCH",
        &format!("/api/connectors/{connector_id}"),
        Some("ui_owner"),
        Some(json!({ "display_name": "改名后的邮箱" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["display_name"], "改名后的邮箱");
    let decrypted =
        connector_store::decrypted_secrets(&pool, &connector_id, &SecretStore::from_key_bytes(KEY))
            .await
            .unwrap();
    assert_eq!(decrypted["smtp_password"], "smtp-secret");

    // Field-level secret patch keeps the other field.
    let (status, patched) = call(
        &app,
        "PATCH",
        &format!("/api/connectors/{connector_id}"),
        Some("ui_owner"),
        Some(json!({ "secrets": { "smtp_password": "smtp-secret-2" } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    let decrypted =
        connector_store::decrypted_secrets(&pool, &connector_id, &SecretStore::from_key_bytes(KEY))
            .await
            .unwrap();
    assert_eq!(decrypted["smtp_password"], "smtp-secret-2");
    assert_eq!(decrypted["imap_password"], "imap-secret");

    // Rotating the signing secret keeps working credentials.
    let (status, rotated) = call(
        &app,
        "POST",
        &format!("/api/connectors/{connector_id}/rotate-secret"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    assert_eq!(rotated["secrets"]["signing_secret"], "***");
    let decrypted =
        connector_store::decrypted_secrets(&pool, &connector_id, &SecretStore::from_key_bytes(KEY))
            .await
            .unwrap();
    assert!(decrypted["signing_secret"].as_str().unwrap().len() == 64);
    assert_eq!(decrypted["smtp_password"], "smtp-secret-2");

    // Listing returns the redacted view.
    let (_, list) = call(
        &app,
        "GET",
        &format!("/api/connectors"),
        Some("ui_other"),
        None,
    )
    .await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["secrets"]["imap_password"], "***");

    // Delete removes it.
    let (status, _) = call(
        &app,
        "DELETE",
        &format!("/api/connectors/{connector_id}"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, list) = call(
        &app,
        "GET",
        &format!("/api/connectors"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert!(list.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn duplicate_mailbox_conflicts() {
    let pool = migrated_pool().await;
    let state = test_state(pool);
    let app = app(state.clone());
    let inbox = setup_inbox(&state).await;

    let body = json!({
        "provider": "email",
        "config": email_config(),
        "secrets": email_secrets(),
    });
    let (status, first) = call(
        &app,
        "POST",
        &format!("/api/connectors"),
        Some("ui_owner"),
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");

    let (status, second) = call(
        &app,
        "POST",
        &format!("/api/connectors"),
        Some("ui_owner"),
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{second}");
    assert_eq!(second["code"], "mailbox_already_bound");
}

#[tokio::test]
async fn invalid_provider_and_config_are_rejected() {
    let pool = migrated_pool().await;
    let state = test_state(pool);
    let app = app(state.clone());
    let inbox = setup_inbox(&state).await;

    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/connectors"),
        Some("ui_owner"),
        Some(json!({ "provider": "nope" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_provider");

    // Missing imap_host + passwords.
    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/connectors"),
        Some("ui_owner"),
        Some(json!({ "provider": "email", "config": {}, "secrets": {} })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_config");

    // Config without secrets still fails (both passwords are required).
    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/connectors"),
        Some("ui_owner"),
        Some(json!({ "provider": "email", "config": email_config() })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_config");
    assert!(
        !body["message"].as_str().unwrap().contains("secret"),
        "error must not echo credential values: {body}"
    );
}

#[tokio::test]
async fn only_channel_managers_can_bind_connectors() {
    let pool = migrated_pool().await;
    let state = test_state(pool);
    let app = app(state.clone());
    let inbox = setup_inbox(&state).await;

    // Credentials are workspace-wide: any member may create one.
    let (status, created) = call(
        &app,
        "POST",
        "/api/connectors",
        Some("ui_other"),
        Some(json!({
            "provider": "email",
            "config": email_config(),
            "secrets": email_secrets(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let connector_id = created["id"].as_str().unwrap().to_string();

    // Binding changes the channel, so only its owner/admin may do it.
    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/channels/{inbox}/connectors"),
        Some("ui_other"),
        Some(json!({ "connector_id": connector_id })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/channels/{inbox}/connectors"),
        Some("ui_owner"),
        Some(json!({ "connector_id": connector_id })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn test_endpoint_reports_probes() {
    let pool = migrated_pool().await;
    let state = test_state(pool);
    let app = app(state.clone());
    let inbox = setup_inbox(&state).await;

    let (status, created) = call(
        &app,
        "POST",
        &format!("/api/connectors"),
        Some("ui_owner"),
        Some(json!({
            "provider": "mock",
            "config": { "account_key": "mock:one" },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let connector_id = created["id"].as_str().unwrap().to_string();

    let (status, report) = call(
        &app,
        "POST",
        &format!("/api/connectors/{connector_id}/test"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["imap"]["ok"], true);
    assert_eq!(report["smtp"]["ok"], true);
}

#[tokio::test]
async fn one_connector_can_be_reused_by_several_channels() {
    let pool = migrated_pool().await;
    let state = test_state(pool.clone());
    let app = app(state.clone());

    let (chat, _) = channels_store::create_channel(
        &pool,
        NewChannel {
            owner_identity_id: "ui_owner",
            kind: ChannelKind::Chat,
            name: Some("普通频道"),
            icon: None,
            icon_color: None,
            topic: None,
            position: 0,
            recipients: &[],
            settings: &json!({}),
        },
    )
    .await
    .unwrap();

    let inbox = setup_inbox(&state).await;
    let (status, created) = call(
        &app,
        "POST",
        "/api/connectors",
        Some("ui_owner"),
        Some(json!({
            "provider": "email",
            "config": email_config(),
            "secrets": email_secrets(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let connector_id = created["id"].as_str().unwrap().to_string();

    for channel_id in [&inbox, &chat.id] {
        let (status, body) = call(
            &app,
            "POST",
            &format!("/api/channels/{channel_id}/connectors"),
            Some("ui_owner"),
            Some(json!({ "connector_id": connector_id })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body.as_array().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn missing_connector_is_404() {
    let pool = migrated_pool().await;
    let state = test_state(pool);
    let app = app(state);

    let (status, body) = call(
        &app,
        "GET",
        "/api/connectors/nope",
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "not_found");
}
