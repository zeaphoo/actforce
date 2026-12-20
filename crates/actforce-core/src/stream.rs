//! Multiplexed `/stream` WebSocket carrying agent events and session status.
//!
//! Protocol (contracts §3.14): `ready`, `sub`/`sub_ok`/`sub_err`, `unsub`,
//! `ev`, `gap`, `ping`/`pong`. Each channel has its own `seq` and an in-memory
//! ring buffer for cursor replay; a gap tells the client to refetch its
//! snapshot from REST. Only `agent:<sessionId>` and `sessions:status` exist.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::chat_api::ChatApiState;

const MAX_FRAME_BYTES: usize = 1024 * 1024;
const MAX_CHANNELS_PER_CONN: usize = 64;
const AGENT_RING_BYTES: usize = 8 * 1024 * 1024;
const RING_MAX_EVENTS: usize = 2048;

struct ChannelState {
    seq: u64,
    ring: VecDeque<(u64, String)>,
    ring_bytes: usize,
    subscribers: HashMap<u64, mpsc::UnboundedSender<Value>>,
}

impl ChannelState {
    fn new() -> Self {
        Self {
            seq: 0,
            ring: VecDeque::new(),
            ring_bytes: 0,
            subscribers: HashMap::new(),
        }
    }

    fn publish(&mut self, data: Value) -> (u64, String) {
        self.seq += 1;
        let seq = self.seq;
        let text = data.to_string();
        self.ring_bytes += text.len();
        self.ring.push_back((seq, text.clone()));
        while self.ring.len() > RING_MAX_EVENTS || self.ring_bytes > AGENT_RING_BYTES {
            if let Some((_, old)) = self.ring.pop_front() {
                self.ring_bytes = self.ring_bytes.saturating_sub(old.len());
            }
        }
        (seq, text)
    }
}

#[derive(Default)]
pub struct StreamHub {
    channels: Mutex<HashMap<String, ChannelState>>,
    next_conn: AtomicU64,
}

#[derive(Debug, Clone)]
pub enum AttachResult {
    Attached { newly_started: bool },
    Gap { from: u64, to: u64 },
}

impl StreamHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn next_connection_id(&self) -> u64 {
        self.next_conn.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn subscribe(
        &self,
        conn_id: u64,
        channel: &str,
        cursor: Option<u64>,
        tx: &mpsc::UnboundedSender<Value>,
    ) -> AttachResult {
        let mut channels = self.channels.lock();
        let existing = channels.get_mut(channel);
        if let Some(state) = existing {
            if let Some(cursor) = cursor {
                let first = state.ring.front().map(|(seq, _)| *seq).unwrap_or(state.seq + 1);
                if cursor > state.seq {
                    // Future cursor: treat as fresh snapshot subscription.
                } else if cursor < first.saturating_sub(1) {
                    let _ = tx.send(json!({
                        "op": "gap",
                        "channel": channel,
                        "from": first,
                        "to": state.seq,
                        "reason": "cursor_too_old",
                    }));
                    return AttachResult::Gap { from: first, to: state.seq };
                } else {
                    for (seq, text) in state.ring.iter() {
                        if *seq > cursor {
                            if let Ok(data) = serde_json::from_str::<Value>(text) {
                                let _ = tx.send(json!({
                                    "op": "ev",
                                    "channel": channel,
                                    "seq": seq,
                                    "data": data,
                                }));
                            }
                        }
                    }
                }
            }
            state.subscribers.insert(conn_id, tx.clone());
            return AttachResult::Attached { newly_started: false };
        }
        let mut state = ChannelState::new();
        state.subscribers.insert(conn_id, tx.clone());
        channels.insert(channel.to_string(), state);
        AttachResult::Attached { newly_started: true }
    }

    pub fn unsubscribe(&self, conn_id: u64, channel: &str) {
        let mut channels = self.channels.lock();
        if let Some(state) = channels.get_mut(channel) {
            state.subscribers.remove(&conn_id);
        }
    }

    pub fn disconnect(&self, conn_id: u64) {
        let mut channels = self.channels.lock();
        for state in channels.values_mut() {
            state.subscribers.remove(&conn_id);
        }
    }

    pub fn publish(&self, channel: &str, data: Value) {
        let mut channels = self.channels.lock();
        let state = channels.entry(channel.to_string()).or_insert_with(ChannelState::new);
        let (seq, _) = state.publish(data.clone());
        let frame = json!({
            "op": "ev",
            "channel": channel,
            "seq": seq,
            "data": data,
        });
        state.subscribers.retain(|_, tx| tx.send(frame.clone()).is_ok());
    }

    /// Publish while creating the channel if it does not exist yet (snapshot
    /// before the first subscriber attaches).
    pub fn ensure_channel_snapshot(&self, channel: &str, snapshot: Value) {
        let mut channels = self.channels.lock();
        let state = channels.entry(channel.to_string()).or_insert_with(ChannelState::new);
        if state.seq == 0 {
            state.publish(snapshot);
        }
    }

    fn _unused(&self) -> HashSet<String> {
        self.channels.lock().keys().cloned().collect()
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct StreamQuery {
    holder: Option<String>,
}

pub async fn handler(
    ws: WebSocketUpgrade,
    State(state): State<ChatApiState>,
    Query(query): Query<StreamQuery>,
    headers: axum::http::HeaderMap,
) -> Response {
    let _ = (query, headers);
    ws.max_message_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| run(state, socket))
}

async fn run(state: ChatApiState, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let conn_id = state.hub.next_connection_id();
    let mut subs: HashMap<u64, String> = HashMap::new();
    let ready = json!({
        "op": "ready",
        "protocol": 1,
        "limits": {
            "channels": MAX_CHANNELS_PER_CONN,
            "frameBytes": MAX_FRAME_BYTES,
        },
    });
    if tx.send(ready).is_err() {
        return;
    }
    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if sink.send(Message::Text(frame.to_string().into())).await.is_err() {
                break;
            }
        }
    });
    let mut heartbeat = tokio::time::interval(Duration::from_secs(25));
    heartbeat.tick().await;
    loop {
        tokio::select! {
            message = stream.next() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        if text.len() > MAX_FRAME_BYTES { break; }
                        let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                        let op = value.get("op").and_then(Value::as_str).unwrap_or("");
                        match op {
                            "hello" | "ping" => {
                                if op == "ping" || value.get("protocol").is_none() {
                                    let _ = tx.send(json!({"op": "pong"}));
                                }
                            }
                            "unsub" => {
                                if let Some(id) = value.get("id").and_then(Value::as_u64) {
                                    if let Some(channel) = subs.remove(&id) {
                                        state.hub.unsubscribe(conn_id, &channel);
                                    }
                                }
                            }
                            "sub" => {
                                let id = value.get("id").and_then(Value::as_u64).unwrap_or(0);
                                let channel = value.get("channel").and_then(Value::as_str).unwrap_or("").to_string();
                                let cursor = value.get("cursor").and_then(Value::as_u64);
                                if subs.len() >= MAX_CHANNELS_PER_CONN {
                                    let _ = tx.send(json!({
                                        "op": "sub_err", "id": id, "channel": channel,
                                        "code": "too_many_channels", "message": "too many channels",
                                    }));
                                    continue;
                                }
                                let valid = channel == "sessions:status"
                                    || channel.strip_prefix("agent:").map(|id| !id.is_empty()).unwrap_or(false);
                                if !valid {
                                    let _ = tx.send(json!({
                                        "op": "sub_err", "id": id, "channel": channel,
                                        "code": "unknown_channel", "message": "No such channel",
                                    }));
                                    continue;
                                }
                                if let Some(session_id) = channel.strip_prefix("agent:") {
                                    if state.registry.open_by_id(session_id).is_err() {
                                        let _ = tx.send(json!({
                                            "op": "sub_err", "id": id, "channel": channel,
                                            "code": "unknown_channel", "message": "No such channel",
                                        }));
                                        continue;
                                    }
                                }
                                match state.hub.subscribe(conn_id, &channel, cursor, &tx) {
                                    AttachResult::Gap { .. } => {}
                                    AttachResult::Attached { newly_started } => {
                                        subs.insert(id, channel.clone());
                                        let _ = tx.send(json!({
                                            "op": "sub_ok", "id": id, "channel": channel,
                                        }));
                                        if newly_started {
                                            start_source(state.clone(), channel.clone());
                                        }
                                    }
                                }
                            }
                            "bye" => break,
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = tx.send(json!({"op": "pong"}));
                        let _ = payload;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
            _ = heartbeat.tick() => {
                let _ = tx.send(json!({"op": "ping"}));
            }
        }
    }
    state.hub.disconnect(conn_id);
    writer.abort();
}

fn start_source(state: ChatApiState, channel: String) {
    if channel == "sessions:status" {
        state.hub.ensure_channel_snapshot(&channel, sessions_status_snapshot(&state));
        tokio::spawn(async move {
            let mut last = String::new();
            let mut interval = tokio::time::interval(Duration::from_millis(1000));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let snapshot = sessions_status_snapshot(&state);
                let text = snapshot.to_string();
                if text != last {
                    last = text;
                    state.hub.publish(&channel, snapshot);
                }
            }
        });
        return;
    }
    let Some(session_id) = channel.clone().strip_prefix("agent:").map(str::to_owned) else {
        return;
    };
    let hub = Arc::clone(&state.hub);
    let registry = Arc::clone(&state.registry);
    tokio::spawn(async move {
        let Ok(runtime) = registry.open_by_id(&session_id) else { return };
        let Ok(mut rx) = runtime.subscribe_ensured().await else { return };
        hub.ensure_channel_snapshot(
            &channel,
            json!({
                "type": "connected",
                "sessionId": session_id,
                "isStreaming": runtime.is_running(),
                "running": runtime.is_running(),
                "pendingExtensionUiIds": [],
            }),
        );
        loop {
            match rx.recv().await {
                Ok(event) => hub.publish(&channel, event),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let _ = registry.open_by_id(&session_id);
                    hub.publish(&channel, json!({
                        "type": "snapshot_required",
                        "sessionId": session_id,
                    }));
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

fn sessions_status_snapshot(state: &ChatApiState) -> Value {
    let running = state.registry.running_ids();
    json!({
        "sessionListVersion": state.index.version(),
        "runningSessionIds": running,
        "awaitingInputSessionIds": [],
        "completionNotificationSuppressedSessionIds": [],
        "subagentsActiveSessionIds": [],
        "sessionUiStateRevision": 0,
        "sessionListSnapshot": true,
    })
}

#[allow(dead_code)]
fn _status(_: StatusCode) -> Response {
    StatusCode::OK.into_response()
}
