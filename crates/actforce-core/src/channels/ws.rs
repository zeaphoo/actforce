//! Channel WebSocket gateway.
//!
//! Deliberately not a Discord-compatible gateway: there is no per-session
//! sequence counter, no ring buffer and no RESUME. Ordering and recovery come
//! from `channel_events.seq` in SQLite, so any process can answer "what did I
//! miss since N" and clients can always fall back to `GET /api/channels/sync`.
//!
//! Flow: hello -> ready -> replay `seq > since` from the DB -> drain events
//! buffered while replaying -> live mode. Push is a hint; a slow client gets a
//! single `sync.required` instead of unbounded buffering.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::Response;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::time::{timeout, MissedTickBehavior};
use tracing::{debug, info, warn};

use crate::channels::hub::ChannelHub;
use crate::channels::models::{typing_event, ChannelEvent};
use crate::channels::routes::{identity_still_valid, resolve_identity_id, Identity};
use crate::channels::store;
use crate::channels::threads::{self, ThreadAccess};
use crate::channels::visibility::Visibility;
use crate::channels::ChannelsState;
use crate::database::DbPool;

const PROTOCOL_VERSION: u64 = 1;
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const OUT_QUEUE: usize = 256;
const AUTH_CHECK_INTERVAL: Duration = Duration::from_secs(30);
const REPLAY_BATCH: u32 = 500;
const SYNC_REQUIRED_THROTTLE: Duration = Duration::from_secs(2);

// Close codes (application-defined range starts at 4000).
const CLOSE_NORMAL: u16 = 1000;
const CLOSE_AUTH_EXPIRED: u16 = 4001;
const CLOSE_UNSUPPORTED_VERSION: u16 = 4002;
const CLOSE_INVALID_IDENTITY: u16 = 4003;
const CLOSE_HELLO_TIMEOUT: u16 = 4004;

pub async fn upgrade(
    ws: WebSocketUpgrade,
    State(state): State<ChannelsState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let identity_id = params.get("identity_id").cloned().unwrap_or_default();
    ws.on_upgrade(move |socket| handle(socket, state, identity_id))
}

async fn close_with(
    sink: &mut futures::stream::SplitSink<WebSocket, Message>,
    code: u16,
    reason: &'static str,
) {
    let _ = sink
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: Utf8Bytes::from(reason),
        })))
        .await;
    let _ = sink.close().await;
}

async fn next_json(stream: &mut futures::stream::SplitStream<WebSocket>) -> Option<Value> {
    loop {
        match stream.next().await {
            Some(Ok(Message::Text(text))) => match serde_json::from_str(text.as_str()) {
                Ok(value) => return Some(value),
                Err(_) => continue,
            },
            Some(Ok(Message::Close(_))) | None => return None,
            Some(Ok(_)) => continue,
            Some(Err(error)) => {
                debug!(error = %error, "channel ws read error during handshake");
                return None;
            }
        }
    }
}

async fn handle(socket: WebSocket, state: ChannelsState, requested_identity: String) {
    let (mut sink, mut stream) = socket.split();

    if requested_identity.trim().is_empty() {
        close_with(&mut sink, CLOSE_INVALID_IDENTITY, "invalid_identity").await;
        return;
    }
    let identity = match resolve_identity_id(&state.pool, &requested_identity).await {
        Ok(identity) => identity,
        Err(_) => {
            close_with(&mut sink, CLOSE_INVALID_IDENTITY, "invalid_identity").await;
            return;
        }
    };

    let hello = match timeout(HELLO_TIMEOUT, next_json(&mut stream)).await {
        Ok(Some(value)) => value,
        _ => {
            close_with(&mut sink, CLOSE_HELLO_TIMEOUT, "hello_timeout").await;
            return;
        }
    };

    if hello.get("type").and_then(Value::as_str) != Some("hello") {
        close_with(&mut sink, CLOSE_HELLO_TIMEOUT, "hello_required").await;
        return;
    }
    if hello.get("v").and_then(Value::as_u64) != Some(PROTOCOL_VERSION) {
        close_with(
            &mut sink,
            CLOSE_UNSUPPORTED_VERSION,
            "unsupported_version",
        )
        .await;
        return;
    }
    if hello.get("identity_id").and_then(Value::as_str) != Some(identity.id.as_str()) {
        close_with(&mut sink, CLOSE_INVALID_IDENTITY, "identity_mismatch").await;
        return;
    }

    let device_id = hello
        .get("device_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // Absent `since` means "live only": a fresh client has already bootstrapped
    // over REST and must not replay the whole retention window. An explicit
    // value (including 0) asks for replay from that cursor.
    let since = hello.get("since").and_then(Value::as_i64).map(|value| value.max(0));

    let visibility = state
        .visibility
        .visible(&state.pool, &identity.id)
        .await
        .unwrap_or(Visibility::All);
    let mut access = ThreadAccess::with_visibility(
        identity.id.clone(),
        identity.is_admin,
        state.thread_visibility.clone(),
    );

    // Subscribe before replaying so no live event can slip through the gap.
    let mut live = state.hub.subscribe();
    let (out_tx, out_rx) = mpsc::channel::<Message>(OUT_QUEUE);
    let lagging = Arc::new(AtomicBool::new(false));
    state.hub.connection_opened();
    let mut writer = tokio::spawn(writer_loop(
        sink,
        out_rx,
        lagging.clone(),
        state.pool.clone(),
        state.hub.clone(),
    ));

    let latest = store::latest_seq(&state.pool).await.unwrap_or(0);
    let ready = json!({
        "v": PROTOCOL_VERSION,
        "type": "ready",
        "identity_id": identity.id,
        "device_id": device_id,
        "seq": latest,
    });
    if !push_json(&out_tx, &lagging, ready) {
        writer.abort();
        return;
    }

    let mut subscription = Subscription::all();
    let mut cursor = since.unwrap_or(latest);

    // Replay from the durable log. If the cursor predates retention, ask the
    // client to bootstrap instead of pretending we can replay it.
    let oldest = store::oldest_seq(&state.pool).await.unwrap_or(None);
    let expired = since.is_some() && oldest.map(|oldest| cursor < oldest - 1).unwrap_or(false);
    if expired {
        push_sync_required(&out_tx, &lagging, "expired", latest);
        cursor = latest;
    } else if cursor < latest {
        'replay: loop {
            let batch = match store::events_since(&state.pool, cursor, REPLAY_BATCH).await {
                Ok(batch) => batch,
                Err(error) => {
                    warn!(error = %error, "channel ws replay failed");
                    push_sync_required(&out_tx, &lagging, "replay_failed", latest);
                    cursor = latest;
                    break 'replay;
                }
            };
            if batch.is_empty() {
                break;
            }
            for event in &batch {
                cursor = cursor.max(event.seq);
                if !deliverable(event, &visibility, &subscription) {
                    continue;
                }
                if !threads::event_allowed(&state.pool, &mut access, &event.kind, &event.data).await {
                    continue;
                }
                if let Ok(text) = serde_json::to_string(event) {
                    if !push_text(&out_tx, &lagging, text) {
                        writer.abort();
                        return;
                    }
                }
            }
            if batch.len() < REPLAY_BATCH as usize {
                break;
            }
            // Yield so a large replay does not starve the runtime.
            tokio::task::yield_now().await;
        }
    }

    // Events that arrived during replay are still in the broadcast buffer.
    loop {
        match live.try_recv() {
            Ok(text) => {
                let Some(value) = serde_json::from_str::<Value>(&text).ok() else {
                    continue;
                };
                let channel = value.get("channel_id").and_then(Value::as_str);
                let seq = value.get("seq").and_then(Value::as_i64);
                if let Some(seq) = seq {
                    if seq <= cursor {
                        continue;
                    }
                    cursor = seq;
                }
                let kind = value.get("type").and_then(Value::as_str).unwrap_or_default();
                let data = value.get("data").cloned().unwrap_or(Value::Null);
                if live_event_allowed(
                    &state,
                    &identity,
                    &subscription,
                    &mut access,
                    kind,
                    &data,
                    channel,
                )
                .await
                    && !push_text(&out_tx, &lagging, text.to_string())
                {
                    writer.abort();
                    return;
                }
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Lagged(skipped)) => {
                warn!(skipped, identity = %identity.id, "channel ws lagged during replay");
                lagging.store(true, Ordering::SeqCst);
            }
            Err(TryRecvError::Closed) => break,
        }
    }

    info!(
        identity = %identity.id,
        since = since.unwrap_or(-1),
        connections = state.hub.connection_count(),
        "channel ws connected"
    );

    let mut auth_tick = tokio::time::interval(AUTH_CHECK_INTERVAL);
    auth_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut close_reason = CLOSE_NORMAL;

    loop {
        tokio::select! {
            _ = &mut writer => break,
            incoming = stream.next() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    let value = match serde_json::from_str::<Value>(text.as_str()) {
                        Ok(value) => value,
                        Err(_) => {
                            push_error(&out_tx, &lagging, "invalid_json", "could not parse message");
                            continue;
                        }
                    };
                    let mut ctx = ClientContext {
                        state: &state,
                        identity: &identity,
                        access: &mut access,
                        out_tx: &out_tx,
                        lagging: &lagging,
                    };
                    let keep_going =
                        handle_client_message(value, &mut subscription, &mut ctx).await;
                    if !keep_going {
                        break;
                    }
                }
                // Ping frames are answered by the WebSocket layer itself.
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(error)) => {
                    debug!(error = %error, "channel ws read error");
                    break;
                }
                _ => {}
            },
            event = live.recv() => match event {
                Ok(text) => {
                    let allowed = match serde_json::from_str::<Value>(&text) {
                        Ok(value) => {
                            let kind =
                                value.get("type").and_then(Value::as_str).unwrap_or_default();
                            let data = value.get("data").cloned().unwrap_or(Value::Null);
                            let channel = value.get("channel_id").and_then(Value::as_str);
                            live_event_allowed(
                                &state,
                                &identity,
                                &subscription,
                                &mut access,
                                kind,
                                &data,
                                channel,
                            )
                            .await
                        }
                        Err(_) => false,
                    };
                    if allowed && !push_text(&out_tx, &lagging, text.to_string()) {
                        break;
                    }
                }
                Err(RecvError::Lagged(skipped)) => {
                    warn!(skipped, identity = %identity.id, "channel ws client is lagging");
                    lagging.store(true, Ordering::SeqCst);
                }
                Err(RecvError::Closed) => break,
            },
            _ = auth_tick.tick() => {
                if !identity_still_valid(&state.pool, &identity.id).await {
                    push_error(&out_tx, &lagging, "auth_expired", "identity is no longer valid");
                    let _ = out_tx.try_send(Message::Close(Some(CloseFrame {
                        code: CLOSE_AUTH_EXPIRED,
                        reason: Utf8Bytes::from("auth_expired"),
                    })));
                    close_reason = CLOSE_AUTH_EXPIRED;
                    break;
                }
            },
        }
    }

    drop(out_tx);
    let _ = writer.await;
    debug!(identity = %identity.id, code = close_reason, "channel ws disconnected");
}

async fn writer_loop(
    mut sink: futures::stream::SplitSink<WebSocket, Message>,
    mut rx: mpsc::Receiver<Message>,
    lagging: Arc<AtomicBool>,
    pool: DbPool,
    hub: Arc<ChannelHub>,
) {
    let mut last_sync: Option<Instant> = None;

    while let Some(message) = rx.recv().await {
        let is_close = matches!(message, Message::Close(_));
        if sink.send(message).await.is_err() {
            break;
        }
        if is_close {
            break;
        }

        if lagging.swap(false, Ordering::SeqCst)
            && last_sync.is_none_or(|at| at.elapsed() >= SYNC_REQUIRED_THROTTLE)
        {
            last_sync = Some(Instant::now());
            let seq = store::latest_seq(&pool).await.unwrap_or(0);
            let text = json!({
                "v": PROTOCOL_VERSION,
                "type": "sync.required",
                "reason": "lagging",
                "seq": seq,
            })
            .to_string();
            if sink.send(Message::Text(Utf8Bytes::from(text))).await.is_err() {
                break;
            }
        }
    }

    let _ = sink.close().await;
    hub.connection_closed();
}

// ---------------------------------------------------------------------------
// Delivery helpers
// ---------------------------------------------------------------------------

struct Subscription {
    /// `None` means "all channels". A set narrows delivery; it never authorizes.
    channels: Option<HashSet<String>>,
    /// `None` means "every thread of the subscribed channels". Messages on the
    /// channel timeline are always delivered.
    threads: Option<HashSet<String>>,
}

impl Subscription {
    fn all() -> Self {
        Self {
            channels: None,
            threads: None,
        }
    }

    fn wants(&self, channel_id: Option<&str>) -> bool {
        match (&self.channels, channel_id) {
            (None, _) => true,
            (Some(_), None) => true,
            (Some(set), Some(id)) => set.contains(id),
        }
    }

    fn wants_thread(&self, thread_id: Option<&str>) -> bool {
        match (&self.threads, thread_id) {
            // No narrowing, or a channel-level event: always wanted.
            (None, _) | (Some(_), None) => true,
            (Some(set), Some(id)) => set.contains(id),
        }
    }
}

fn deliverable(event: &ChannelEvent, visibility: &Visibility, subscription: &Subscription) -> bool {
    visibility.allows_optional(event.channel_id.as_deref())
        && subscription.wants(event.channel_id.as_deref())
        && subscription.wants_thread(threads::event_thread_id(&event.kind, &event.data))
}

fn should_deliver(text: &str, visibility: &Visibility, subscription: &Subscription) -> bool {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => {
            let channel = value.get("channel_id").and_then(Value::as_str);
            let kind = value.get("type").and_then(Value::as_str).unwrap_or_default();
            let thread = value
                .get("data")
                .and_then(|data| threads::event_thread_id(kind, data));
            visibility.allows_optional(channel)
                && subscription.wants(channel)
                && subscription.wants_thread(thread)
        }
        Err(_) => false,
    }
}

/// Live delivery check: channel visibility is re-evaluated from the database
/// per event so membership changes (especially removal from a work channel)
/// take effect immediately on already-open sockets.
async fn live_event_allowed(
    state: &ChannelsState,
    identity: &Identity,
    subscription: &Subscription,
    access: &mut ThreadAccess,
    kind: &str,
    data: &Value,
    channel_id: Option<&str>,
) -> bool {
    if !subscription.wants(channel_id)
        || !subscription.wants_thread(threads::event_thread_id(kind, data))
    {
        return false;
    }
    if let Some(channel_id) = channel_id {
        let allowed = state
            .visibility
            .allows_channel(&state.pool, &identity.id, identity.is_admin, channel_id)
            .await
            .unwrap_or(false);
        if !allowed {
            return false;
        }
    }
    threads::event_allowed(&state.pool, access, kind, data).await
}

fn string_array(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn push_text(tx: &mpsc::Sender<Message>, lagging: &AtomicBool, text: String) -> bool {
    match tx.try_send(Message::Text(Utf8Bytes::from(text))) {
        Ok(()) => true,
        Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
            lagging.store(true, Ordering::SeqCst);
            true
        }
        Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => false,
    }
}

fn push_json(tx: &mpsc::Sender<Message>, lagging: &AtomicBool, value: Value) -> bool {
    push_text(tx, lagging, value.to_string())
}

fn push_error(
    tx: &mpsc::Sender<Message>,
    lagging: &AtomicBool,
    code: &str,
    message: &str,
) {
    push_json(tx, lagging, json!({ "type": "error", "code": code, "message": message }));
}

fn push_sync_required(
    tx: &mpsc::Sender<Message>,
    lagging: &AtomicBool,
    reason: &str,
    seq: i64,
) {
    push_json(
        tx,
        lagging,
        json!({ "v": PROTOCOL_VERSION, "type": "sync.required", "reason": reason, "seq": seq }),
    );
}

/// Returns false when the connection should be closed (queue gone).
struct ClientContext<'a> {
    state: &'a ChannelsState,
    identity: &'a Identity,
    access: &'a mut ThreadAccess,
    out_tx: &'a mpsc::Sender<Message>,
    lagging: &'a AtomicBool,
}

async fn handle_client_message(
    value: Value,
    subscription: &mut Subscription,
    ctx: &mut ClientContext<'_>,
) -> bool {
    let ClientContext {
        state,
        identity,
        access,
        out_tx,
        lagging,
    } = ctx;
    let kind = value.get("type").and_then(Value::as_str).unwrap_or_default();

    match kind {
        "ping" => push_json(out_tx, lagging, json!({ "type": "pong" })),
        "ack" => true,
        "subscribe" => {
            let has_channels = value.get("channel_ids").is_some();
            let has_threads = value.get("thread_ids").is_some();
            if !has_channels && !has_threads {
                // Backwards compatibility: a bare `subscribe` means "everything".
                *subscription = Subscription::all();
                return true;
            }

            if has_channels {
                let requested = string_array(&value, "channel_ids");
                if requested.is_empty() {
                    subscription.channels = None;
                } else {
                    let mut valid = HashSet::new();
                    let mut invalid = Vec::new();
                    for channel_id in &requested {
                        let allowed = match store::get_channel(&state.pool, channel_id).await {
                            Ok(Some(_)) => state
                                .visibility
                                .allows_channel(
                                    &state.pool,
                                    &identity.id,
                                    identity.is_admin,
                                    channel_id,
                                )
                                .await
                                .unwrap_or(false),
                            _ => false,
                        };
                        if allowed {
                            valid.insert(channel_id.clone());
                        } else {
                            invalid.push(channel_id.clone());
                        }
                    }
                    if !invalid.is_empty() {
                        push_error(
                            out_tx,
                            lagging,
                            "unknown_channel",
                            &format!(
                                "ignored unknown or invisible channels: {}",
                                invalid.join(", ")
                            ),
                        );
                    }
                    subscription.channels = if valid.is_empty() { None } else { Some(valid) };
                }
            }

            if has_threads {
                let requested = string_array(&value, "thread_ids");
                if requested.is_empty() {
                    subscription.threads = None;
                } else {
                    let mut valid = HashSet::new();
                    let mut invalid = Vec::new();
                    for thread_id in &requested {
                        let ok = match threads::get_thread(&state.pool, thread_id).await {
                            Ok(Some(thread)) => {
                                state
                                    .visibility
                                    .allows_channel(
                                        &state.pool,
                                        &identity.id,
                                        identity.is_admin,
                                        &thread.channel_id,
                                    )
                                    .await
                                    .unwrap_or(false)
                                    && access.allows(&state.pool, thread_id).await
                            }
                            _ => false,
                        };
                        if ok {
                            valid.insert(thread_id.clone());
                        } else {
                            invalid.push(thread_id.clone());
                        }
                    }
                    if !invalid.is_empty() {
                        push_error(
                            out_tx,
                            lagging,
                            "unknown_thread",
                            &format!(
                                "ignored unknown or invisible threads: {}",
                                invalid.join(", ")
                            ),
                        );
                    }
                    subscription.threads = if valid.is_empty() { None } else { Some(valid) };
                }
            }
            true
        }
        "unsubscribe" => {
            if value.get("channel_ids").is_some() {
                let requested = string_array(&value, "channel_ids");
                let mut current = match &subscription.channels {
                    Some(set) => set.clone(),
                    None => match store::list_channels(&state.pool, true).await {
                        Ok(channels) => channels.into_iter().map(|channel| channel.id).collect(),
                        Err(error) => {
                            warn!(error = %error, "channel ws could not list channels");
                            return true;
                        }
                    },
                };
                for channel_id in requested {
                    current.remove(&channel_id);
                }
                subscription.channels = Some(current);
            }

            if value.get("thread_ids").is_some() {
                let requested = string_array(&value, "thread_ids");
                let mut current = match &subscription.threads {
                    Some(set) => set.clone(),
                    None => {
                        let channel_ids: Vec<String> = match &subscription.channels {
                            Some(set) => set.iter().cloned().collect(),
                            None => match store::list_channels(&state.pool, true).await {
                                Ok(channels) => {
                                    channels.into_iter().map(|channel| channel.id).collect()
                                }
                                Err(error) => {
                                    warn!(error = %error, "channel ws could not list channels");
                                    return true;
                                }
                            },
                        };
                        let mut set = HashSet::new();
                        for channel_id in channel_ids {
                            if let Ok(threads) =
                                threads::list_threads(&state.pool, &channel_id, true, None, 100)
                                    .await
                            {
                                set.extend(threads.into_iter().map(|thread| thread.id));
                            }
                        }
                        set
                    }
                };
                for thread_id in requested {
                    current.remove(&thread_id);
                }
                subscription.threads = Some(current);
            }
            true
        }
        "typing" => {
            let Some(channel_id) = value.get("channel_id").and_then(Value::as_str) else {
                push_error(out_tx, lagging, "invalid_typing", "channel_id is required");
                return true;
            };
            if !state
                .visibility
                .allows_channel(&state.pool, &identity.id, identity.is_admin, channel_id)
                .await
                .unwrap_or(false)
            {
                return true;
            }
            if store::get_channel(&state.pool, channel_id)
                .await
                .ok()
                .flatten()
                .is_none()
            {
                return true;
            }
            if state.typing.should_broadcast(channel_id, &identity.id) {
                let payload = typing_event(channel_id, &identity.id, &identity.sender_name);
                state.hub.broadcast(Arc::<str>::from(payload.to_string()));
            }
            true
        }
        "hello" => {
            push_error(out_tx, lagging, "already_ready", "hello was already processed");
            true
        }
        other => {
            push_error(
                out_tx,
                lagging,
                "unknown_type",
                &format!("unknown message type: {other}"),
            );
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::models::ChannelEvent;

    fn event(seq: i64, channel_id: &str) -> ChannelEvent {
        ChannelEvent {
            seq,
            kind: "message.create".into(),
            channel_id: Some(channel_id.into()),
            data: json!({}),
        }
    }

    #[test]
    fn all_subscription_accepts_everything() {
        let subscription = Subscription::all();
        let visibility = Visibility::All;
        assert!(deliverable(&event(1, "ch_1"), &visibility, &subscription));
        assert!(subscription.wants(None));
    }

    #[test]
    fn visibility_and_subscription_are_both_required() {
        let subscription = Subscription {
            channels: Some(HashSet::from(["ch_1".to_string()])),
            threads: None,
        };
        let visible = Visibility::Only(HashSet::from(["ch_1".to_string()]));
        let hidden = Visibility::Only(HashSet::from(["ch_2".to_string()]));

        assert!(deliverable(&event(1, "ch_1"), &visible, &subscription));
        // Subscribed but not visible.
        assert!(!deliverable(&event(1, "ch_1"), &hidden, &subscription));
        // Visible but not subscribed (narrowed away).
        assert!(!deliverable(&event(1, "ch_2"), &Visibility::All, &subscription));
    }

    #[test]
    fn thread_subscription_narrows_thread_events_only() {
        let subscription = Subscription {
            channels: None,
            threads: Some(HashSet::from(["th_1".to_string()])),
        };

        let mut event = ChannelEvent {
            seq: 1,
            kind: "message.create".into(),
            channel_id: Some("ch_1".into()),
            data: json!({ "thread_id": "th_1" }),
        };
        assert!(deliverable(&event, &Visibility::All, &subscription));

        event.data = json!({ "thread_id": "th_2" });
        assert!(!deliverable(&event, &Visibility::All, &subscription));

        // Channel timeline messages are still delivered.
        event.data = json!({});
        assert!(deliverable(&event, &Visibility::All, &subscription));

        // Thread metadata for other threads is narrowed away too.
        let other_thread = ChannelEvent {
            seq: 2,
            kind: "thread.update".into(),
            channel_id: Some("ch_1".into()),
            data: json!({ "id": "th_2", "archived": true }),
        };
        assert!(!deliverable(&other_thread, &Visibility::All, &subscription));
    }

    #[tokio::test]
    async fn full_queue_marks_lagging_without_blocking() {
        let (tx, mut rx) = mpsc::channel::<Message>(1);
        let lagging = AtomicBool::new(false);

        assert!(push_text(&tx, &lagging, "first".to_string()));
        // Queue is full: the event is dropped and the flag is raised.
        assert!(push_text(&tx, &lagging, "second".to_string()));
        assert!(lagging.load(Ordering::SeqCst));

        assert!(matches!(rx.recv().await, Some(Message::Text(_))));
        drop(rx);
        // Closed receiver tells the caller to stop the connection.
        assert!(!push_text(&tx, &lagging, "closed".to_string()));
    }

    #[test]
    fn ephemeral_events_skip_seq_dedupe_but_are_filtered() {
        let typing = json!({
            "type": "typing.start",
            "channel_id": "ch_1",
            "data": { "identity_id": "ui_1" }
        })
        .to_string();
        let subscription = Subscription {
            channels: Some(HashSet::from(["ch_2".to_string()])),
            threads: None,
        };
        assert!(!should_deliver(&typing, &Visibility::All, &subscription));
        assert!(should_deliver(&typing, &Visibility::All, &Subscription::all()));
    }
}
