//! Tests for inbound pipeline: contact identity, thread merging, idempotency.

use chrono::{Duration, SecondsFormat, Utc};
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;

use crate::channels::store;
use crate::channels::support::inbound::{
    email_external_key, ignore_reason, ingest, normalize_message_id, Inbound, InboundContact,
    MailMeta,
};
use crate::channels::support::store as support_store;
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

async fn setup_inbox(pool: &DbPool) -> String {
    let channel_id = support_store::create_support_channel_for_test(pool, "售前咨询").await;
    support_store::insert_connector_for_test(
        pool,
        "cn1",
        &channel_id,
        "email",
        "email:support@example.com",
    )
    .await;
    channel_id
}

fn mail(external_id: &str, from: &str, subject: &str, content: &str) -> Inbound {
    Inbound {
        connector_id: "cn1".to_string(),
        external_message_id: external_id.to_string(),
        contact: InboundContact {
            external_key: email_external_key(from).unwrap(),
            display_name: "张三".to_string(),
            email: Some(from.to_ascii_lowercase()),
            reply_to: None,
        },
        content: content.to_string(),
        attachments: vec![],
        subject: Some(subject.to_string()),
        references: vec![],
        raw_meta: json!({}),
    }
}

async fn backdate_case(pool: &DbPool, thread_id: &str, minutes: i64) {
    let ts = (Utc::now() - Duration::minutes(minutes))
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    sqlx::query("UPDATE support_cases SET last_activity_at = ? WHERE thread_id = ?")
        .bind(&ts)
        .bind(thread_id)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn new_mail_creates_ticket_and_same_contact_reuses_it() {
    let pool = migrated_pool().await;
    let inbox = setup_inbox(&pool).await;

    let first = ingest(&pool, &mail("<M1@client>", "Foo@Example.com", "登录报错", "打不开")).await.unwrap();
    assert!(first.created_case);
    assert!(!first.duplicate);
    assert_eq!(first.message.external_id.as_deref(), Some("M1@client"));
    assert_eq!(first.message.sender_kind.as_str(), "contact");
    assert_eq!(first.events.len(), 2, "thread.create + message.create");
    assert_eq!(first.events[0].kind, "thread.create");
    assert_eq!(first.events[1].kind, "message.create");

    // Thread owner is the inbox owner; no user_identities row is created.
    let owner: (String,) = sqlx::query_as("SELECT owner_identity_id FROM threads WHERE id = ?")
        .bind(&first.thread_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(owner.0, "ui_owner");
    let identities: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM user_identities")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(identities.0, 0);

    // Same contact, different subject, no reply chain → same ticket.
    let second = ingest(&pool, &mail("<M2@client>", "foo@example.com", "还是有问题", "重试了")).await.unwrap();
    assert!(!second.created_case);
    assert!(!second.duplicate);
    assert_eq!(second.thread_id, first.thread_id);
    assert_eq!(second.events.len(), 1, "message.create only");

    let contacts: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM external_contacts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(contacts.0, 1, "one contact per address per inbox");

    let messages = support_store::case_messages(&pool, &first.thread_id, None, None, 50)
        .await
        .unwrap();
    assert_eq!(messages.len(), 2);

    // Connector health timestamp updated.
    let last_inbound: (Option<String>,) =
        sqlx::query_as("SELECT last_inbound_at FROM connectors WHERE id = 'cn1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(last_inbound.0.is_some());

    // Inbox scoping: another inbox gets its own ticket for the same address.
    let _ = inbox;
}

#[tokio::test]
async fn one_open_ticket_per_contact_is_enforced_by_the_database() {
    let pool = migrated_pool().await;
    let inbox = setup_inbox(&pool).await;
    let first = ingest(&pool, &mail("<M1@client>", "foo@example.com", "A", "hi")).await.unwrap();

    let (contact_id,): (String,) =
        sqlx::query_as("SELECT contact_id FROM support_cases WHERE thread_id = ?")
            .bind(&first.thread_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // A second open ticket for the same contact must be rejected by
    // ux_support_cases_open_contact, not silently inserted.
    let now = store::now_iso();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query(
        "INSERT INTO support_cases (thread_id, channel_id, contact_id, last_activity_at, created_at, updated_at)          VALUES ('th_other', ?, ?, ?, ?, ?)",
    )
    .bind(&inbox)
    .bind(&contact_id)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&mut *conn)
    .await
    .expect_err("second open ticket for the same contact must fail");
}

#[tokio::test]
async fn contact_messages_are_unread_for_workspace_members() {
    let pool = migrated_pool().await;
    let _inbox = setup_inbox(&pool).await;

    let first = ingest(&pool, &mail("<M1@client>", "foo@example.com", "A", "hi")).await.unwrap();

    let unread = store::unread_counts(&pool, "ui_reader").await.unwrap();
    let thread_unread = unread
        .iter()
        .find(|entry| entry.thread_id.as_deref() == Some(first.thread_id.as_str()))
        .expect("thread unread entry");
    assert_eq!(thread_unread.count, 1, "contact message counts as unread");
    assert_eq!(thread_unread.channel_id, _inbox);

    // Marking the ticket read clears it; the inbox timeline stays empty.
    store::mark_read(&pool, "ui_reader", store::MessageScope::Thread(&first.thread_id), Some(&first.message.id))
        .await
        .unwrap();
    let unread = store::unread_counts(&pool, "ui_reader").await.unwrap();
    assert!(unread
        .iter()
        .all(|entry| entry.thread_id.as_deref() != Some(first.thread_id.as_str())));

    // The event carries thread_id so clients can route the realtime update.
    assert!(first
        .events
        .iter()
        .any(|event| event.kind == "message.create"
            && event.data["thread_id"].as_str() == Some(first.thread_id.as_str())));
}

#[tokio::test]
async fn silence_window_closes_old_ticket_and_opens_new() {
    let pool = migrated_pool().await;
    let _inbox = setup_inbox(&pool).await;

    let first = ingest(&pool, &mail("<M1@client>", "foo@example.com", "A", "first")).await.unwrap();

    // Backdate past the 42-day window.
    backdate_case(&pool, &first.thread_id, 43 * 24 * 60).await;

    let second = ingest(&pool, &mail("<M2@client>", "foo@example.com", "B", "second")).await.unwrap();
    assert!(second.created_case, "past the window a new ticket opens");
    assert_ne!(second.thread_id, first.thread_id);

    let closed: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT closed_at, close_reason FROM support_cases WHERE thread_id = ?",
    )
    .bind(&first.thread_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(closed.0.is_some());
    assert_eq!(closed.1.as_deref(), Some("inactive"));

    // Window 0 means never reuse.
    sqlx::query(
        "UPDATE channels SET settings = json_set(settings, '$.thread_silence_minutes', 0) WHERE id = ?",
    )
    .bind(&_inbox)
    .execute(&pool)
    .await
    .unwrap();
    let third = ingest(&pool, &mail("<M3@client>", "foo@example.com", "C", "third")).await.unwrap();
    assert!(third.created_case);
    assert_ne!(third.thread_id, second.thread_id);
}

#[tokio::test]
async fn reply_hit_reopens_closed_ticket_regardless_of_window() {
    let pool = migrated_pool().await;
    let _inbox = setup_inbox(&pool).await;

    let first = ingest(&pool, &mail("<M1@client>", "foo@example.com", "A", "first")).await.unwrap();

    // Close the ticket and backdate it far past the window.
    let mut conn = pool.acquire().await.unwrap();
    crate::channels::support::threading::set_closed(&mut conn, &first.thread_id, true, Some("manual"))
        .await
        .unwrap();
    drop(conn);
    backdate_case(&pool, &first.thread_id, 200 * 24 * 60).await;

    let mut reply = mail("<M2@client>", "foo@example.com", "Re: A", "还有问题");
    reply.references = vec!["<M1@client>".to_string()];
    let second = ingest(&pool, &reply).await.unwrap();
    assert!(!second.created_case);
    assert!(second.reopened);
    assert_eq!(second.thread_id, first.thread_id);

    let closed: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT closed_at, close_reason FROM support_cases WHERE thread_id = ?",
    )
    .bind(&first.thread_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(closed.0.is_none());
    assert!(closed.1.is_none());
}

#[tokio::test]
async fn closed_ticket_without_reference_starts_a_new_ticket() {
    let pool = migrated_pool().await;
    let _inbox = setup_inbox(&pool).await;

    let first = ingest(&pool, &mail("<M1@client>", "foo@example.com", "A", "first")).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let _ = crate::channels::support::threading::set_closed(
        &mut conn,
        &first.thread_id,
        true,
        Some("manual"),
    )
    .await
    .unwrap();
    drop(conn);

    let second = ingest(&pool, &mail("<M2@client>", "foo@example.com", "B", "again")).await.unwrap();
    assert!(second.created_case);
    assert_ne!(second.thread_id, first.thread_id);
}

#[tokio::test]
async fn duplicate_external_id_is_ignored() {
    let pool = migrated_pool().await;
    let _inbox = setup_inbox(&pool).await;
    let events_before: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM channel_events")
        .fetch_one(&pool)
        .await
        .unwrap();

    let first = ingest(&pool, &mail("<M1@client>", "foo@example.com", "A", "first")).await.unwrap();
    let again = ingest(&pool, &mail("M1@client", "foo@example.com", "A", "first")).await.unwrap();
    assert!(again.duplicate);
    assert!(again.events.is_empty());
    assert_eq!(again.message.id, first.message.id);
    assert_eq!(again.thread_id, first.thread_id);

    let count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM channel_messages WHERE channel_id = (SELECT channel_id FROM channel_connectors WHERE connector_id='cn1')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count.0, 1);

    let events_after: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM channel_events")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        events_after.0 - events_before.0,
        2,
        "thread.create + message.create only, nothing on re-delivery"
    );
}

#[tokio::test]
async fn mail_filters_and_identity_helpers() {
    assert_eq!(
        email_external_key(" Zhang@Example.COM "),
        Some("email:zhang@example.com".to_string())
    );
    assert_eq!(email_external_key("not-an-address"), None);
    assert_eq!(email_external_key("a@localhost"), None);
    assert_eq!(normalize_message_id(" <A@B> "), "A@B");

    let own = vec!["support@example.com".to_string()];
    let normal = MailMeta {
        from: Some("foo@example.com"),
        has_content: true,
        self_addresses: &own,
        ..Default::default()
    };
    assert_eq!(ignore_reason(&normal), None);

    assert_eq!(
        ignore_reason(&MailMeta {
            auto_submitted: Some("auto-replied"),
            ..normal_base(&own)
        }),
        Some("auto_submitted")
    );
    assert_eq!(
        ignore_reason(&MailMeta {
            precedence: Some("bulk"),
            ..normal_base(&own)
        }),
        Some("bulk_precedence")
    );
    assert_eq!(
        ignore_reason(&MailMeta {
            list_id: Some("<list.example.com>"),
            ..normal_base(&own)
        }),
        Some("list_id")
    );
    assert_eq!(
        ignore_reason(&MailMeta {
            auto_response_suppress: true,
            ..normal_base(&own)
        }),
        Some("auto_response_suppress")
    );
    assert_eq!(
        ignore_reason(&MailMeta {
            is_report: true,
            ..normal_base(&own)
        }),
        Some("bounce_report")
    );
    assert_eq!(
        ignore_reason(&MailMeta {
            from: Some("mailer-daemon@example.com"),
            ..normal_base(&own)
        }),
        Some("bounce_report")
    );
    assert_eq!(
        ignore_reason(&MailMeta {
            from: Some("support@example.com"),
            ..normal_base(&own)
        }),
        Some("self_sent")
    );
    assert_eq!(
        ignore_reason(&MailMeta {
            has_content: false,
            ..normal_base(&own)
        }),
        Some("empty")
    );
    assert_eq!(
        ignore_reason(&MailMeta {
            from: Some("broken"),
            ..normal_base(&own)
        }),
        Some("invalid_address")
    );
}

fn normal_base<'a>(own: &'a [String]) -> MailMeta<'a> {
    MailMeta {
        auto_submitted: None,
        precedence: None,
        list_id: None,
        auto_response_suppress: false,
        is_report: false,
        from: Some("foo@example.com"),
        has_content: true,
        self_addresses: own,
    }
}

#[tokio::test]
async fn separate_inboxes_keep_contacts_and_tickets_apart() {
    let pool = migrated_pool().await;
    let _inbox_a = setup_inbox(&pool).await;

    let inbox_b = support_store::create_support_channel_for_test(&pool, "售后").await;
    support_store::insert_connector_for_test(
        &pool,
        "cn2",
        &inbox_b,
        "email",
        "email:after@example.com",
    )
    .await;

    let a = ingest(&pool, &mail("<M1@client>", "foo@example.com", "A", "hi")).await.unwrap();
    let mut second_inbox = mail("<M2@client>", "foo@example.com", "B", "hi again");
    second_inbox.connector_id = "cn2".to_string();
    let b = ingest(&pool, &second_inbox).await.unwrap();
    assert_ne!(a.thread_id, b.thread_id);

    let contacts: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM external_contacts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(contacts.0, 2, "same address in two inboxes → two contacts");
}
