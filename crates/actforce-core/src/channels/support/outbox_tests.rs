//! Outbox worker tests: success, retry/backoff, dead, stale lease reclaim.

use std::sync::Arc;

use sqlx::sqlite::SqlitePoolOptions;

use crate::channels::store;
use crate::channels::support::connectors::crypto::SecretStore;
use crate::channels::support::connectors::mock::{FailingConnector, MockConnector};
use crate::channels::support::connectors::Registry;
use crate::channels::support::outbox;
use crate::channels::support::store::{self as support_store, CaseReply, NewCase};
use crate::database::DbPool;

const KEY: [u8; 32] = [11u8; 32];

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

fn registry() -> Registry {
    Registry::new()
        .register(Arc::new(MockConnector::new()))
        .register(Arc::new(FailingConnector::new()))
}

async fn setup(pool: &DbPool, provider: &str) -> (String, String) {
    let channel_id = support_store::create_support_channel_for_test(pool, "售后").await;

    let connector = crate::channels::support::connectors::store::create(
        pool,
        &crate::channels::support::connectors::models::ConnectorCreateRequest {
            provider: provider.to_string(),
            direction: None,
            account_key: None,
            display_name: None,
            enabled: None,
            config: Some(serde_json::json!({ "account_key": format!("{provider}:one") })),
            secrets: None,
        },
        &registry(),
        &SecretStore::from_key_bytes(KEY),
    )
    .await
    .unwrap();
    crate::channels::support::connectors::store::bind(pool, &channel_id, &connector.id)
        .await
        .unwrap();
    (channel_id, connector.id)
}

async fn open_case_with_connector(pool: &DbPool, inbox: &str, connector_id: &str) -> String {
    let (case, _) = support_store::create_case(
        pool,
        NewCase {
            channel_id: inbox,
            owner_identity_id: "ui_owner",
            external_key: Some("email:foo@example.com"),
            contact_name: Some("张三"),
            contact_email: Some("foo@example.com"),
            subject: Some("订单问题"),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE support_cases SET connector_id = ? WHERE thread_id = ?")
        .bind(connector_id)
        .bind(&case.thread_id)
        .execute(pool)
        .await
        .unwrap();
    case.thread_id
}

async fn reply(pool: &DbPool, thread_id: &str, content: &str) -> String {
    let case = support_store::fetch_case(pool, thread_id)
        .await
        .unwrap()
        .unwrap();
    let (message, _) = support_store::send_case_message(
        pool,
        &case,
        CaseReply {
            content,
            sender_id: "ui_owner",
            sender_name: "客服",
            client_msg_id: None,
        },
    )
    .await
    .unwrap();
    message.id
}

#[tokio::test]
async fn successful_send_marks_delivered_and_records_message_id() {
    let pool = migrated_pool().await;
    let (inbox, connector_id) = setup(&pool, "mock").await;
    let thread_id = open_case_with_connector(&pool, &inbox, &connector_id).await;
    let message_id = reply(&pool, &thread_id, "您好，已为您处理").await;

    let report = outbox::run_once(&pool, &registry(), &SecretStore::from_key_bytes(KEY))
        .await
        .unwrap();
    assert_eq!(report.claimed, 1);
    assert_eq!(report.sent, 1);

    let row: (String, Option<String>) =
        sqlx::query_as("SELECT state, sent_at FROM outbox WHERE message_id = ?")
            .bind(&message_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row.0, "sent");
    assert!(row.1.is_some());

    let external: (Option<String>,) =
        sqlx::query_as("SELECT external_id FROM channel_messages WHERE id = ?")
            .bind(&message_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(external.0.as_deref(), Some("mock-external-id"));

    let last_out: (Option<String>,) =
        sqlx::query_as("SELECT last_outbound_at FROM connectors WHERE id = ?")
            .bind(&connector_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(last_out.0.is_some());
}

#[tokio::test]
async fn failing_send_backs_off_then_dies() {
    let pool = migrated_pool().await;
    let (inbox, connector_id) = setup(&pool, "mock-fail").await;
    let thread_id = open_case_with_connector(&pool, &inbox, &connector_id).await;
    let message_id = reply(&pool, &thread_id, "会失败的回复").await;

    let report = outbox::run_once(&pool, &registry(), &SecretStore::from_key_bytes(KEY))
        .await
        .unwrap();
    assert_eq!(report.failed, 1);

    let row: (String, i64, Option<String>) =
        sqlx::query_as("SELECT state, attempts, next_attempt_at FROM outbox WHERE message_id = ?")
            .bind(&message_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row.0, "failed");
    assert_eq!(row.1, 1);
    assert!(row.2.is_some(), "backoff schedules the next attempt");

    // Force attempts to the limit; the next failure becomes dead.
    sqlx::query(
        "UPDATE outbox SET attempts = 9, next_attempt_at = ? WHERE message_id = ?",
    )
    .bind(store::now_iso())
    .bind(&message_id)
    .execute(&pool)
    .await
    .unwrap();
    let report = outbox::run_once(&pool, &registry(), &SecretStore::from_key_bytes(KEY))
        .await
        .unwrap();
    assert_eq!(report.dead, 1);
    let state: (String,) = sqlx::query_as("SELECT state FROM outbox WHERE message_id = ?")
        .bind(&message_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state.0, "dead");
}

#[tokio::test]
async fn stale_lease_is_reclaimed() {
    let pool = migrated_pool().await;
    let (inbox, connector_id) = setup(&pool, "mock").await;
    let thread_id = open_case_with_connector(&pool, &inbox, &connector_id).await;
    let message_id = reply(&pool, &thread_id, "卡在发送中").await;

    let old = (chrono::Utc::now() - chrono::Duration::minutes(30))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    sqlx::query("UPDATE outbox SET state = 'sending', locked_at = ? WHERE message_id = ?")
        .bind(&old)
        .bind(&message_id)
        .execute(&pool)
        .await
        .unwrap();

    let reclaimed = outbox::reclaim_stale(&pool).await.unwrap();
    assert_eq!(reclaimed, 1);
    let row: (String, Option<String>) =
        sqlx::query_as("SELECT state, locked_at FROM outbox WHERE message_id = ?")
            .bind(&message_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row.0, "pending");
    assert!(row.1.is_none());
}

#[tokio::test]
async fn contact_without_address_fails_without_sending() {
    let pool = migrated_pool().await;
    let (inbox, connector_id) = setup(&pool, "mock").await;
    let thread_id = open_case_with_connector(&pool, &inbox, &connector_id).await;
    let message_id = reply(&pool, &thread_id, "收件人缺失").await;

    sqlx::query("UPDATE external_contacts SET email = NULL, reply_to = NULL")
        .execute(&pool)
        .await
        .unwrap();

    let report = outbox::run_once(&pool, &registry(), &SecretStore::from_key_bytes(KEY))
        .await
        .unwrap();
    assert_eq!(report.claimed, 1);
    assert_eq!(report.failed, 1);

    let row: (String, Option<String>) =
        sqlx::query_as("SELECT state, last_error FROM outbox WHERE message_id = ?")
            .bind(&message_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row.0, "failed");
    assert!(row.1.unwrap().contains("no email address"));
}

#[tokio::test]
async fn one_in_flight_delivery_per_ticket() {
    let pool = migrated_pool().await;
    let (inbox, connector_id) = setup(&pool, "mock").await;
    let thread_id = open_case_with_connector(&pool, &inbox, &connector_id).await;
    let first = reply(&pool, &thread_id, "第一条").await;
    let _second = reply(&pool, &thread_id, "第二条").await;

    let claimed = outbox::claim(&pool, 4).await.unwrap();
    assert_eq!(claimed.len(), 1, "only the oldest reply of a ticket is claimed");
    assert_eq!(claimed[0].message_id, first);

    outbox::mark_sent(&pool, &first, Some("ext-1")).await.unwrap();
    let claimed = outbox::claim(&pool, 4).await.unwrap();
    assert_eq!(claimed.len(), 1, "the next reply follows after the first is sent");
    assert_ne!(claimed[0].message_id, first);
}
