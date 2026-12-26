//! End-to-end WebSocket tests: a real listener, real HTTP writes, real clients.
//!
//! These cover the parts unit tests cannot: handshake, replay-vs-live semantics,
//! subscription narrowing across two connections, and private-thread filtering
//! on the push path.

use std::time::Duration;

use axum::Router;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePoolOptions;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

use crate::channels::{router, thread_router, ChannelsState};
use crate::database::DbPool;

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct Server {
    http: String,
    ws: String,
    pool: DbPool,
    path: std::path::PathBuf,
}

async fn spawn_server() -> Server {
    let path = std::env::temp_dir().join(format!("actforce-ws-{}.db", uuid::Uuid::new_v4()));
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .expect("open temp db");
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("migrations run");

    let app = Router::new()
        .nest("/api/channels", router())
        .nest("/api/threads", thread_router())
        .with_state(ChannelsState::new(pool.clone()));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service()).await;
    });

    Server {
        http: format!("http://{addr}"),
        ws: format!("ws://{addr}/api/channels/ws"),
        pool,
        path,
    }
}

impl Server {
    async fn post(&self, path: &str, identity: &str, body: Value) -> Value {
        let response = reqwest::Client::new()
            .post(format!("{}{}", self.http, path))
            .header("X-Identity-Id", identity)
            .json(&body)
            .send()
            .await
            .expect("http request");
        let status = response.status();
        let text = response.text().await.expect("body");
        assert!(status.is_success(), "POST {path} -> {status}: {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    async fn get(&self, path: &str, identity: &str) -> Value {
        let response = reqwest::Client::new()
            .get(format!("{}{}", self.http, path))
            .header("X-Identity-Id", identity)
            .send()
            .await
            .expect("http request");
        let status = response.status();
        let text = response.text().await.expect("body");
        assert!(status.is_success(), "GET {path} -> {status}: {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Connect, send `hello`, and wait for `ready`. `since` omitted = live only.
async fn connect(server: &Server, identity: &str, since: Option<i64>) -> (Ws, i64) {
    let (mut ws, _) = connect_async(format!("{}?identity_id={identity}", server.ws))
        .await
        .expect("ws connect");
    let mut hello = json!({ "v": 1, "type": "hello", "identity_id": identity });
    if let Some(since) = since {
        hello["since"] = json!(since);
    }
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .expect("hello");

    let ready = next_frame(&mut ws, Duration::from_secs(5)).await;
    assert_eq!(ready["type"], "ready", "{ready}");
    (ws, ready["seq"].as_i64().unwrap_or(0))
}

async fn next_frame(ws: &mut Ws, timeout: Duration) -> Value {
    loop {
        let next = tokio::time::timeout(timeout, ws.next())
            .await
            .expect("timed out waiting for a frame");
        match next {
            Some(Ok(Message::Text(text))) => {
                return serde_json::from_str(&text).expect("json frame");
            }
            Some(Ok(_)) => continue,
            Some(Err(error)) => panic!("ws error: {error}"),
            None => panic!("ws closed"),
        }
    }
}

/// Collect frames until the connection is quiet for `quiet` ms.
async fn drain(ws: &mut Ws, quiet: Duration) -> Vec<Value> {
    let mut frames = Vec::new();
    loop {
        match tokio::time::timeout(quiet, ws.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                frames.push(serde_json::from_str(&text).expect("json frame"));
            }
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(error))) => panic!("ws error: {error}"),
            Ok(None) => break,
            Err(_) => break,
        }
    }
    frames
}

fn message_ids(frames: &[Value]) -> Vec<&str> {
    frames
        .iter()
        .filter(|frame| frame["type"] == "message.create")
        .filter_map(|frame| frame["data"]["id"].as_str())
        .collect()
}

async fn seed_channel(server: &Server, identity: &str) -> String {
    let channel = server
        .post("/api/channels", identity, json!({ "name": "e2e" }))
        .await;
    channel["id"].as_str().expect("channel id").to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_clients_get_their_own_slice() {
    let server = spawn_server().await;
    let channel_id = seed_channel(&server, "ui_a").await;

    let (mut all, _) = connect(&server, "ui_a", None).await;
    let (mut narrowed, _) = connect(&server, "ui_b", None).await;

    all.send(Message::Text(json!({ "type": "subscribe" }).to_string().into()))
        .await
        .unwrap();

    let thread = server
        .post(
            &format!("/api/channels/{channel_id}/threads"),
            "ui_a",
            json!({ "name": "kept" }),
        )
        .await;
    let kept_thread = thread["id"].as_str().unwrap().to_string();
    narrowed
        .send(Message::Text(
            json!({ "type": "subscribe", "channel_ids": [], "thread_ids": [kept_thread] })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();

    let timeline = server
        .post(
            &format!("/api/channels/{channel_id}/messages"),
            "ui_a",
            json!({ "content": "timeline" }),
        )
        .await;
    let kept = server
        .post(
            &format!("/api/threads/{kept_thread}/messages"),
            "ui_a",
            json!({ "content": "kept thread" }),
        )
        .await;

    let dropped_thread = server
        .post(
            &format!("/api/channels/{channel_id}/threads"),
            "ui_a",
            json!({ "name": "dropped" }),
        )
        .await;
    let dropped = server
        .post(
            &format!("/api/threads/{}/messages", dropped_thread["id"].as_str().unwrap()),
            "ui_a",
            json!({ "content": "other thread" }),
        )
        .await;

    let all_ids: Vec<String> = message_ids(&drain(&mut all, Duration::from_millis(400)).await)
        .into_iter()
        .map(str::to_string)
        .collect();
    let narrowed_ids: Vec<String> = message_ids(&drain(&mut narrowed, Duration::from_millis(400)).await)
        .into_iter()
        .map(str::to_string)
        .collect();

    for expected in [&timeline, &kept, &dropped] {
        let id = expected["id"].as_str().unwrap();
        assert!(all_ids.iter().any(|value| value == id), "all subscription missed {id}");
    }
    assert!(
        narrowed_ids.iter().any(|value| value == timeline["id"].as_str().unwrap()),
        "channel timeline messages are always delivered"
    );
    assert!(
        narrowed_ids.iter().any(|value| value == kept["id"].as_str().unwrap()),
        "subscribed thread delivered"
    );
    assert!(
        !narrowed_ids.iter().any(|value| value == dropped["id"].as_str().unwrap()),
        "other threads are narrowed away"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnect_replays_only_when_since_is_given() {
    let server = spawn_server().await;
    let channel_id = seed_channel(&server, "ui_a").await;

    let (mut first, seq) = connect(&server, "ui_a", None).await;
    first.close(None).await.ok();

    let missed = server
        .post(
            &format!("/api/channels/{channel_id}/messages"),
            "ui_a",
            json!({ "content": "while offline" }),
        )
        .await;

    let (mut resumed, _) = connect(&server, "ui_a", Some(seq)).await;
    let replayed: Vec<String> = message_ids(&drain(&mut resumed, Duration::from_millis(400)).await)
        .into_iter()
        .map(str::to_string)
        .collect();
    assert!(
        replayed.iter().any(|value| value == missed["id"].as_str().unwrap()),
        "explicit since replays the gap"
    );

    // A fresh client (no `since`) must not receive history.
    let (mut fresh, _) = connect(&server, "ui_a", None).await;
    let history: Vec<String> = message_ids(&drain(&mut fresh, Duration::from_millis(400)).await)
        .into_iter()
        .map(str::to_string)
        .collect();
    assert!(history.is_empty(), "no replay without since: {history:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_thread_events_skip_non_members() {
    let server = spawn_server().await;
    let channel_id = seed_channel(&server, "ui_a").await;

    let (mut owner, _) = connect(&server, "ui_a", None).await;
    let (mut outsider, _) = connect(&server, "ui_b", None).await;

    let thread = server
        .post(
            &format!("/api/channels/{channel_id}/threads"),
            "ui_a",
            json!({ "name": "secret", "is_private": true }),
        )
        .await;
    let thread_id = thread["id"].as_str().unwrap().to_string();

    let secret = server
        .post(
            &format!("/api/threads/{thread_id}/messages"),
            "ui_a",
            json!({ "content": "only members" }),
        )
        .await;

    let owner_frames = drain(&mut owner, Duration::from_millis(400)).await;
    let outsider_frames = drain(&mut outsider, Duration::from_millis(400)).await;

    let secret_id = secret["id"].as_str().unwrap();
    assert!(
        message_ids(&owner_frames).contains(&secret_id),
        "owner receives the private thread message"
    );
    assert!(
        !message_ids(&outsider_frames).contains(&secret_id),
        "non-members must not receive private thread events"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unread_and_read_endpoints_agree() {
    let server = spawn_server().await;
    let channel_id = seed_channel(&server, "ui_a").await;

    server
        .post(
            &format!("/api/channels/{channel_id}/messages"),
            "ui_b",
            json!({ "content": "from bob" }),
        )
        .await;

    let unread = server.get("/api/channels/unread", "ui_a").await;
    assert_eq!(unread["channels"][0]["channel_id"], channel_id);
    assert_eq!(unread["channels"][0]["count"], 1);

    server
        .post(&format!("/api/channels/{channel_id}/read"), "ui_a", json!({}))
        .await;
    let unread = server.get("/api/channels/unread", "ui_a").await;
    assert!(unread["channels"].as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removed_work_participant_stops_receiving_live_events_and_readd_recovers() {
    use crate::channels::models::ChannelKind;
    use crate::channels::store::{create_channel, NewChannel};

    let server = spawn_server().await;
    sqlx::query(
        "INSERT INTO user_identities (id) VALUES ('ui_owner'), ('ui_bob'), ('ui_other')",
    )
    .execute(&server.pool)
    .await
    .unwrap();

    let recipients = vec!["ui_bob".to_string()];
    let (channel, _) = create_channel(
        &server.pool,
        NewChannel {
            owner_identity_id: "ui_owner",
            kind: ChannelKind::Work,
            name: Some("work ws"),
            icon: None,
            icon_color: None,
            topic: None,
            position: 0,
            recipients: &recipients,
            settings: &json!({}),
            agent: None,
        },
    )
    .await
    .unwrap();
    let channel_id = channel.id;

    let (mut owner, _) = connect(&server, "ui_owner", None).await;
    let (mut bob, _) = connect(&server, "ui_bob", None).await;

    let before_removal = server
        .post(
            &format!("/api/channels/{channel_id}/messages"),
            "ui_owner",
            json!({ "content": "visible before removal" }),
        )
        .await;
    let before_id = before_removal["id"].as_str().unwrap();
    let owner_frames = drain(&mut owner, Duration::from_millis(400)).await;
    let bob_frames = drain(&mut bob, Duration::from_millis(400)).await;
    assert!(message_ids(&owner_frames).contains(&before_id));
    assert!(
        message_ids(&bob_frames).contains(&before_id),
        "participant receives work channel events before removal"
    );

    let response = reqwest::Client::new()
        .delete(format!(
            "{}/api/channels/{channel_id}/participants/ui_bob",
            server.http
        ))
        .header("X-Identity-Id", "ui_owner")
        .send()
        .await
        .expect("delete participant");
    assert!(response.status().is_success(), "{}", response.text().await.unwrap());

    let bob_removal_frames = drain(&mut bob, Duration::from_millis(400)).await;
    assert!(
        bob_removal_frames
            .iter()
            .all(|frame| frame["channel_id"] != channel_id.as_str()),
        "removed participant must not receive the channel.update event: {bob_removal_frames:?}"
    );
    let _ = drain(&mut owner, Duration::from_millis(200)).await;

    // Revoked immediately over REST as well.
    let response = reqwest::Client::new()
        .get(format!("{}/api/channels/{channel_id}", server.http))
        .header("X-Identity-Id", "ui_bob")
        .send()
        .await
        .expect("get channel after removal");
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);

    let after_removal = server
        .post(
            &format!("/api/channels/{channel_id}/messages"),
            "ui_owner",
            json!({ "content": "hidden after removal" }),
        )
        .await;
    let hidden_id = after_removal["id"].as_str().unwrap();
    let owner_frames = drain(&mut owner, Duration::from_millis(400)).await;
    let bob_frames = drain(&mut bob, Duration::from_millis(400)).await;
    assert!(
        message_ids(&owner_frames).contains(&hidden_id),
        "owner still receives channel events"
    );
    assert!(
        !message_ids(&bob_frames).contains(&hidden_id),
        "old connection must not receive events after removal: {bob_frames:?}"
    );

    // Re-add on the same live connection: subsequent events are delivered.
    let readded = server
        .post(
            &format!("/api/channels/{channel_id}/participants"),
            "ui_owner",
            json!({ "identity_id": "ui_bob" }),
        )
        .await;
    assert_eq!(readded["identity_id"], "ui_bob");
    assert_eq!(readded["role"], "member");
    let _ = drain(&mut bob, Duration::from_millis(300)).await;
    let _ = drain(&mut owner, Duration::from_millis(300)).await;

    let restored = server
        .post(
            &format!("/api/channels/{channel_id}/messages"),
            "ui_owner",
            json!({ "content": "visible after re-add" }),
        )
        .await;
    let restored_id = restored["id"].as_str().unwrap();
    let bob_frames = drain(&mut bob, Duration::from_millis(400)).await;
    assert!(
        message_ids(&bob_frames).contains(&restored_id),
        "re-added member receives live events again: {bob_frames:?}"
    );
    let owner_frames = drain(&mut owner, Duration::from_millis(400)).await;
    assert!(message_ids(&owner_frames).contains(&restored_id));
}
