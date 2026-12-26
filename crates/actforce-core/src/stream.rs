//! Multiplexed `/stream` WebSocket carrying agent events and session status.
//!
//! Protocol (contracts §3.14): `ready`, `sub`/`sub_ok`/`sub_err`, `unsub`,
//! `ev`, `gap`, `ping`/`pong`. Each channel has its own `seq` and an in-memory
//! ring buffer for cursor replay; a gap tells the client to refetch its
//! snapshot from REST. Only `agent:<sessionId>` and `sessions:status` exist.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

const STREAM_PROTOCOL_VERSION: u64 = 1;
const MAX_FRAME_BYTES: usize = 1024 * 1024;
const MAX_CHANNELS_PER_CONN: usize = 64;
const AGENT_RING_BYTES: usize = 8 * 1024 * 1024;
const RING_MAX_EVENTS: usize = 2048;
const IDLE_CHANNEL_GRACE: Duration = Duration::from_secs(60);
const CLEANUP_INTERVAL: Duration = Duration::from_secs(10);

struct ChannelState {
    seq: u64,
    ring: VecDeque<(u64, String)>,
    ring_bytes: usize,
    subscribers: HashMap<u64, mpsc::UnboundedSender<Value>>,
    created_at: Instant,
    idle_since: Option<Instant>,
    source_abort: Option<tokio::task::AbortHandle>,
    cancel: Arc<AtomicBool>,
}

impl ChannelState {
    fn new() -> Self {
        Self {
            seq: 0,
            ring: VecDeque::new(),
            ring_bytes: 0,
            subscribers: HashMap::new(),
            created_at: Instant::now(),
            idle_since: Some(Instant::now()),
            source_abort: None,
            cancel: Arc::new(AtomicBool::new(false)),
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

    fn mark_idle_if_empty(&mut self) {
        if self.subscribers.is_empty() {
            if self.idle_since.is_none() {
                self.idle_since = Some(Instant::now());
            }
        } else {
            self.idle_since = None;
        }
    }

    fn deliver(&mut self, channel: &str, seq: u64, data: Value) {
        let frame = json!({
            "op": "ev",
            "channel": channel,
            "seq": seq,
            "data": data,
        });
        self.subscribers.retain(|_, tx| tx.send(frame.clone()).is_ok());
        self.mark_idle_if_empty();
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

    /// Starts the background reaper that removes channels which have had no
    /// subscribers for the idle grace period. Safe to call outside a runtime.
    pub fn spawn_reaper(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let hub = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(CLEANUP_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await;
            loop {
                interval.tick().await;
                hub.cleanup_idle(IDLE_CHANNEL_GRACE);
            }
        });
    }

    /// Remove channels that have been idle (no subscribers) for at least
    /// `grace`, aborting their source tasks. Returns the removed channel names.
    pub fn cleanup_idle(&self, grace: Duration) -> Vec<String> {
        let now = Instant::now();
        let mut channels = self.channels.lock();
        let idle: Vec<String> = channels
            .iter()
            .filter(|(_, state)| {
                state.subscribers.is_empty()
                    && state
                        .idle_since
                        .map(|since| now.saturating_duration_since(since) >= grace)
                        .unwrap_or(false)
            })
            .map(|(name, _)| name.clone())
            .collect();
        let mut removed = Vec::with_capacity(idle.len());
        for name in idle {
            if let Some(mut state) = channels.remove(&name) {
                state.cancel.store(true, Ordering::Release);
                if let Some(abort) = state.source_abort.take() {
                    abort.abort();
                }
                removed.push(name);
            }
        }
        removed.sort();
        removed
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
            } else if channel == "sessions:status" {
                // The status channel carries complete snapshots; a reconnect
                // within the idle grace period still needs the latest one.
                if let Some((seq, text)) = state.ring.back() {
                    if let Ok(data) = serde_json::from_str::<Value>(text) {
                        let _ = tx.send(json!({
                            "op": "ev",
                            "channel": channel,
                            "seq": seq,
                            "data": data,
                        }));
                    }
                }
            } else if channel.starts_with("auth:") {
                // Auth channels replay all buffered flow events (initial
                // auth/device-code event first) so subscribers never miss the
                // start event when they connect after the flow began.
                for (seq, text) in state.ring.iter() {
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
            state.subscribers.insert(conn_id, tx.clone());
            state.idle_since = None;
            return AttachResult::Attached { newly_started: false };
        }
        let mut state = ChannelState::new();
        state.subscribers.insert(conn_id, tx.clone());
        state.idle_since = None;
        channels.insert(channel.to_string(), state);
        AttachResult::Attached { newly_started: true }
    }

    pub fn unsubscribe(&self, conn_id: u64, channel: &str) {
        let mut channels = self.channels.lock();
        if let Some(state) = channels.get_mut(channel) {
            state.subscribers.remove(&conn_id);
            state.mark_idle_if_empty();
        }
    }

    pub fn disconnect(&self, conn_id: u64) {
        let mut channels = self.channels.lock();
        for state in channels.values_mut() {
            state.subscribers.remove(&conn_id);
            state.mark_idle_if_empty();
        }
    }

    pub fn publish(&self, channel: &str, data: Value) {
        let mut channels = self.channels.lock();
        let state = channels.entry(channel.to_string()).or_insert_with(ChannelState::new);
        let (seq, _) = state.publish(data.clone());
        state.deliver(channel, seq, data);
    }

    /// Publish a live event only if the channel still exists and belongs to
    /// this source task (it was not cleaned up and recreated).
    fn publish_for_source(&self, channel: &str, token: &Arc<AtomicBool>, data: Value) -> bool {
        let mut channels = self.channels.lock();
        let Some(state) = channels.get_mut(channel) else { return false };
        if !Arc::ptr_eq(&state.cancel, token) || token.load(Ordering::Acquire) {
            return false;
        }
        let (seq, _) = state.publish(data.clone());
        state.deliver(channel, seq, data);
        true
    }

    /// Publish while creating the channel if it does not exist yet (snapshot
    /// before the first subscriber attaches).
    pub fn ensure_channel_snapshot(&self, channel: &str, snapshot: Value) {
        let mut channels = self.channels.lock();
        let state = channels.entry(channel.to_string()).or_insert_with(ChannelState::new);
        if state.seq == 0 {
            let (seq, _) = state.publish(snapshot.clone());
            state.deliver(channel, seq, snapshot);
        }
    }

    fn ensure_channel_snapshot_for_source(
        &self,
        channel: &str,
        token: &Arc<AtomicBool>,
        snapshot: Value,
    ) -> bool {
        let mut channels = self.channels.lock();
        let Some(state) = channels.get_mut(channel) else { return false };
        if !Arc::ptr_eq(&state.cancel, token) || token.load(Ordering::Acquire) {
            return false;
        }
        if state.seq == 0 {
            let (seq, _) = state.publish(snapshot.clone());
            state.deliver(channel, seq, snapshot);
        }
        true
    }

    fn source_token(&self, channel: &str) -> Option<Arc<AtomicBool>> {
        self.channels
            .lock()
            .get(channel)
            .map(|state| Arc::clone(&state.cancel))
    }

    fn register_source_abort(
        &self,
        channel: &str,
        token: &Arc<AtomicBool>,
        abort: tokio::task::AbortHandle,
    ) {
        let mut channels = self.channels.lock();
        if let Some(state) = channels.get_mut(channel) {
            if Arc::ptr_eq(&state.cancel, token) && !token.load(Ordering::Acquire) {
                state.source_abort = Some(abort);
                return;
            }
        }
        abort.abort();
    }

    pub fn debug_snapshot(&self) -> Value {
        let channels = self.channels.lock();
        let mut entries: Vec<Value> = channels
            .iter()
            .map(|(name, state)| {
                json!({
                    "channel": name,
                    "seq": state.seq,
                    "subscribers": state.subscribers.len(),
                    "subscriberCount": state.subscribers.len(),
                    "ringBytes": state.ring_bytes,
                    "ringEvents": state.ring.len(),
                    "ageMs": state.created_at.elapsed().as_millis() as u64,
                    "idleMs": state.idle_since.map(|since| since.elapsed().as_millis() as u64),
                })
            })
            .collect();
        entries.sort_by(|left, right| {
            left.get("channel")
                .and_then(Value::as_str)
                .cmp(&right.get("channel").and_then(Value::as_str))
        });
        let subscriber_count: usize = channels.values().map(|state| state.subscribers.len()).sum();
        let ring_bytes: usize = channels.values().map(|state| state.ring_bytes).sum();
        json!({
            "protocol": STREAM_PROTOCOL_VERSION,
            "limits": {
                "channels": MAX_CHANNELS_PER_CONN,
                "channelsPerConnection": MAX_CHANNELS_PER_CONN,
                "frameBytes": MAX_FRAME_BYTES,
                "ringBytes": AGENT_RING_BYTES,
                "ringMaxEvents": RING_MAX_EVENTS,
                "idleGraceMs": IDLE_CHANNEL_GRACE.as_millis() as u64,
            },
            "channelCount": channels.len(),
            "subscriberCount": subscriber_count,
            "ringBytes": ring_bytes,
            "channels": entries,
        })
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct StreamQuery {
    holder: Option<String>,
    identity_id: Option<String>,
}

/// Build the header map used for work-execution session authorization. Browser
/// WebSocket clients cannot set custom headers, so they may pass the identity
/// as `?identity_id=`; an explicit `X-Identity-Id` header always wins.
fn authorization_headers(
    headers: &axum::http::HeaderMap,
    identity_override: Option<&str>,
) -> axum::http::HeaderMap {
    let mut effective = headers.clone();
    if effective.contains_key("X-Identity-Id") {
        return effective;
    }
    let Some(identity) = identity_override.map(str::trim).filter(|value| !value.is_empty()) else {
        return effective;
    };
    if let Ok(value) = axum::http::HeaderValue::from_str(identity) {
        effective.insert("X-Identity-Id", value);
    }
    effective
}

pub async fn handler(
    ws: WebSocketUpgrade,
    State(state): State<ChatApiState>,
    Query(query): Query<StreamQuery>,
    headers: axum::http::HeaderMap,
) -> Response {
    ws.max_message_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| run(state, socket, headers, query.identity_id))
}

async fn run(
    state: ChatApiState,
    socket: WebSocket,
    headers: axum::http::HeaderMap,
    identity_override: Option<String>,
) {
    let (mut sink, mut stream) = socket.split();
    let auth_headers = authorization_headers(&headers, identity_override.as_deref());
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let conn_id = state.hub.next_connection_id();
    let mut subs: HashMap<u64, String> = HashMap::new();
    let ready = json!({
        "op": "ready",
        "protocol": STREAM_PROTOCOL_VERSION,
        "limits": {
            "channels": MAX_CHANNELS_PER_CONN,
            "frameBytes": MAX_FRAME_BYTES,
        },
    });
    if tx.send(ready).is_err() {
        return;
    }
    let (control_tx, mut control_rx) = mpsc::unbounded_channel::<Message>();
    enum WriterOut {
        Text(Value),
        Control(Message),
    }
    let writer = tokio::spawn(async move {
        loop {
            let next = tokio::select! {
                frame = rx.recv() => frame.map(WriterOut::Text),
                control = control_rx.recv() => control.map(WriterOut::Control),
            };
            let Some(out) = next else { break };
            let message = match out {
                WriterOut::Text(frame) => Message::Text(frame.to_string().into()),
                WriterOut::Control(control) => control,
            };
            if sink.send(message).await.is_err() {
                break;
            }
        }
    });
    let mut heartbeat = tokio::time::interval(Duration::from_secs(25));
    heartbeat.tick().await;
    let mut awaiting_pong = false;
    let mut missed = 0u32;
    loop {
        tokio::select! {
            message = stream.next() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        if text.len() > MAX_FRAME_BYTES { break; }
                        let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                        let op = value.get("op").and_then(Value::as_str).unwrap_or("");
                        match op {
                            "hello" => {}
                            "ping" => {
                                let _ = tx.send(json!({"op": "pong"}));
                            }
                            "cmd" => {
                                let channel = value
                                    .get("channel")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                if let Some(session_id) = channel.strip_prefix("agent:").map(str::to_owned) {
                                    let request_id = value
                                        .get("payload")
                                        .and_then(|payload| payload.get("requestId"))
                                        .cloned()
                                        .unwrap_or(Value::Null);
                                    if !crate::channels::work::records::authorize_work_execution_session(
                                        &state.db_pool,
                                        &auth_headers,
                                        &session_id,
                                    )
                                    .await
                                    {
                                        let _ = tx.send(json!({
                                            "op": "cmd_result",
                                            "channel": channel,
                                            "id": request_id,
                                            "status": 403,
                                            "body": {
                                                "code": "work_execution_forbidden",
                                                "message": "work execution session is restricted to channel participants",
                                            },
                                        }));
                                        continue;
                                    }
                                    let mut payload = value.get("payload").cloned().unwrap_or(Value::Null);
                                    if let Some(object) = payload.as_object_mut() {
                                        object.remove("requestId");
                                    }
                                    let command_state = state.clone();
                                    let command_tx = tx.clone();
                                    let command_channel = channel.clone();
                                    tokio::spawn(async move {
                                        let response = crate::agent_routes::run_command(
                                            command_state,
                                            session_id,
                                            payload,
                                        )
                                        .await;
                                        let status = response.status().as_u16();
                                        let body = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024)
                                            .await
                                            .ok()
                                            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                                            .unwrap_or(Value::Null);
                                        let _ = command_tx.send(json!({
                                            "op": "cmd_result",
                                            "channel": command_channel,
                                            "id": request_id,
                                            "status": status,
                                            "body": body,
                                        }));
                                    });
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
                                let auth_flow_id = channel
                                    .strip_prefix("auth:")
                                    .filter(|id| !id.is_empty())
                                    .map(str::to_string);
                                let valid = channel == "sessions:status"
                                    || auth_flow_id.is_some()
                                    || channel.strip_prefix("agent:").map(|id| !id.is_empty()).unwrap_or(false);
                                if !valid {
                                    let _ = tx.send(json!({
                                        "op": "sub_err", "id": id, "channel": channel,
                                        "code": "unknown_channel", "message": "No such channel",
                                    }));
                                    continue;
                                }
                                if let Some(flow_id) = auth_flow_id.as_deref() {
                                    let claims = match crate::auth::require_admin_claims(&headers) {
                                        Ok(claims) => claims,
                                        Err(_) => {
                                            let _ = tx.send(json!({
                                                "op": "sub_err", "id": id, "channel": channel,
                                                "code": "unauthorized", "message": "Admin authentication required",
                                            }));
                                            continue;
                                        }
                                    };
                                    match state.oauth.flow_owner(flow_id) {
                                        Some(owner) if owner == claims.sub => {}
                                        Some(_) => {
                                            let _ = tx.send(json!({
                                                "op": "sub_err", "id": id, "channel": channel,
                                                "code": "forbidden", "message": "OAuth flow belongs to another admin",
                                            }));
                                            continue;
                                        }
                                        None => {
                                            let _ = tx.send(json!({
                                                "op": "sub_err", "id": id, "channel": channel,
                                                "code": "unknown_channel", "message": "No such channel",
                                            }));
                                            continue;
                                        }
                                    }
                                    if let Some(initial) = state.oauth.initial_event(flow_id) {
                                        state.hub.ensure_channel_snapshot(&channel, initial);
                                    }
                                }
                                if let Some(session_id) = channel.strip_prefix("agent:") {
                                    if state.registry.open_by_id(session_id).is_err() {
                                        let _ = tx.send(json!({
                                            "op": "sub_err", "id": id, "channel": channel,
                                            "code": "unknown_channel", "message": "No such channel",
                                        }));
                                        continue;
                                    }
                                    if !crate::channels::work::records::authorize_work_execution_session(
                                        &state.db_pool,
                                        &auth_headers,
                                        session_id,
                                    )
                                    .await
                                    {
                                        let _ = tx.send(json!({
                                            "op": "sub_err", "id": id, "channel": channel,
                                            "code": "forbidden",
                                            "message": "work execution session is restricted to channel participants",
                                        }));
                                        continue;
                                    }
                                }
                                match state.hub.subscribe(conn_id, &channel, cursor, &tx) {
                                    AttachResult::Gap { .. } => {}
                                    AttachResult::Attached { newly_started } => {
                                        subs.insert(id, channel.clone());
                                        if let Some(flow_id) = auth_flow_id.as_deref() {
                                            state.oauth.attach_connection(flow_id, conn_id);
                                        }
                                        if newly_started && channel.starts_with("agent:") {
                                            // Attach the runtime event bridge before
                                            // acknowledging the subscription, so a
                                            // prompt sent right after `sub_ok` cannot
                                            // outrun the event receiver.
                                            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
                                            start_source(state.clone(), channel.clone(), Some(ready_tx));
                                            let tx_copy = tx.clone();
                                            let channel_copy = channel.clone();
                                            tokio::spawn(async move {
                                                if ready_rx.await.is_ok() {
                                                    let _ = tx_copy.send(json!({
                                                        "op": "sub_ok", "id": id, "channel": channel_copy,
                                                    }));
                                                } else {
                                                    let _ = tx_copy.send(json!({
                                                        "op": "sub_err", "id": id, "channel": channel_copy,
                                                        "code": "unknown_channel", "message": "No such channel",
                                                    }));
                                                }
                                            });
                                        } else {
                                            let _ = tx.send(json!({
                                                "op": "sub_ok", "id": id, "channel": channel,
                                            }));
                                            if newly_started {
                                                start_source(state.clone(), channel.clone(), None);
                                            }
                                        }
                                    }
                                }
                            }
                            "bye" => break,
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = control_tx.send(Message::Pong(payload));
                    }
                    Some(Ok(Message::Pong(_))) => {
                        awaiting_pong = false;
                        missed = 0;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
            _ = heartbeat.tick() => {
                if awaiting_pong {
                    missed += 1;
                    if missed >= 2 {
                        break;
                    }
                }
                awaiting_pong = true;
                let _ = control_tx.send(Message::Ping(Default::default()));
            }
        }
    }
    state.hub.disconnect(conn_id);
    state.oauth.disconnect_connection(conn_id);
    writer.abort();
}

fn start_source(
    state: ChatApiState,
    channel: String,
    ready: Option<tokio::sync::oneshot::Sender<()>>,
) {
    let Some(token) = state.hub.source_token(&channel) else { return };
    if token.load(Ordering::Acquire) {
        return;
    }
    if channel == "sessions:status" {
        if !state
            .hub
            .ensure_channel_snapshot_for_source(&channel, &token, sessions_status_snapshot(&state))
        {
            return;
        }
        if let Some(ready) = ready {
            let _ = ready.send(());
        }
        let hub = Arc::clone(&state.hub);
        let cancel = Arc::clone(&token);
        let source_state = state.clone();
        let source_channel = channel.clone();
        let task = tokio::spawn(async move {
            let mut last = String::new();
            let mut interval = tokio::time::interval(Duration::from_millis(1000));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                let snapshot = sessions_status_snapshot(&source_state);
                let text = snapshot.to_string();
                if text != last {
                    last = text;
                    if cancel.load(Ordering::Acquire) {
                        break;
                    }
                    hub.publish_for_source(&source_channel, &cancel, snapshot);
                }
            }
        });
        state
            .hub
            .register_source_abort(&channel, &token, task.abort_handle());
        return;
    }
    let Some(session_id) = channel.clone().strip_prefix("agent:").map(str::to_owned) else {
        return;
    };
    let hub = Arc::clone(&state.hub);
    let registry = Arc::clone(&state.registry);
    let cancel = Arc::clone(&token);
    let source_channel = channel.clone();
    let task = tokio::spawn(async move {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let Ok(runtime) = registry.open_by_id(&session_id) else { return };
        let Ok(mut rx) = runtime.subscribe_ensured().await else { return };
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let mut connected = runtime.state().await;
        if !connected.is_object() {
            connected = json!({});
        }
        if let Some(object) = connected.as_object_mut() {
            let running = runtime.is_running();
            object.insert("type".into(), json!("connected"));
            object.insert("sessionId".into(), json!(session_id));
            object.insert("isStreaming".into(), json!(running));
            object.insert("running".into(), json!(running));
            object.insert("pendingExtensionUiIds".into(), json!([]));
            object
                .entry("queuedMessages".to_string())
                .or_insert_with(|| json!({"steering": [], "followUp": []}));
            object
                .entry("parkedMessages".to_string())
                .or_insert_with(|| json!([]));
        }
        if !hub.ensure_channel_snapshot_for_source(&source_channel, &cancel, connected) {
            return;
        }
        if let Some(ready) = ready {
            let _ = ready.send(());
        }
        loop {
            match rx.recv().await {
                Ok(event) => {
                    if cancel.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(projected) =
                        crate::agent_runtime::events::to_client_agent_event(event)
                    {
                        hub.publish_for_source(&source_channel, &cancel, projected);
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let _ = registry.open_by_id(&session_id);
                    hub.publish_for_source(&source_channel, &cancel, json!({
                        "type": "snapshot_required",
                        "sessionId": session_id,
                    }));
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    state
        .hub
        .register_source_abort(&channel, &token, task.abort_handle());
}

fn sessions_status_snapshot(state: &ChatApiState) -> Value {
    let mut snapshot = state.sessions_status_payload();
    if let Some(object) = snapshot.as_object_mut() {
        object.insert("sessionListSnapshot".into(), json!(true));
    }
    snapshot
}

#[allow(dead_code)]
fn _status(_: StatusCode) -> Response {
    StatusCode::OK.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_query_accepts_identity_id_and_authorization_headers_prefer_header() {
        let query: StreamQuery = serde_json::from_value(json!({ "identity_id": "ui_bob" })).unwrap();
        assert_eq!(query.identity_id.as_deref(), Some("ui_bob"));

        let empty = axum::http::HeaderMap::new();
        let from_query = authorization_headers(&empty, Some("ui_bob"));
        assert_eq!(
            from_query.get("X-Identity-Id").and_then(|value| value.to_str().ok()),
            Some("ui_bob")
        );
        assert!(
            !authorization_headers(&empty, None).contains_key("X-Identity-Id"),
            "missing identity must stay missing so work execution sessions are rejected"
        );
        assert!(
            !authorization_headers(&empty, Some("   ")).contains_key("X-Identity-Id")
        );

        let mut headers = axum::http::HeaderMap::new();
        headers.insert("X-Identity-Id", "ui_owner".parse().unwrap());
        let prefixed = authorization_headers(&headers, Some("ui_bob"));
        assert_eq!(
            prefixed.get("X-Identity-Id").and_then(|value| value.to_str().ok()),
            Some("ui_owner")
        );
    }

    #[test]
    fn cleanup_respects_grace_subscribers_and_resubscribes_fresh() {
        let hub = StreamHub::new();
        let (tx1, mut rx1) = mpsc::unbounded_channel();
        match hub.subscribe(1, "agent:s1", None, &tx1) {
            AttachResult::Attached { newly_started } => assert!(newly_started),
            other => panic!("unexpected attach: {other:?}"),
        }
        hub.ensure_channel_snapshot("agent:s1", json!({"type": "connected"}));
        let snapshot = rx1.try_recv().expect("snapshot frame");
        assert_eq!(snapshot["op"], "ev");
        assert_eq!(snapshot["seq"], 1);
        assert_eq!(snapshot["data"]["type"], "connected");

        hub.publish("agent:s1", json!({"type": "delta"}));
        let delta = rx1.try_recv().expect("delta frame");
        assert_eq!(delta["seq"], 2);

        // Never remove a channel while a subscriber remains attached.
        assert!(hub.cleanup_idle(Duration::ZERO).is_empty());
        assert_eq!(hub.debug_snapshot()["channels"][0]["subscribers"], 1);

        // After the last subscriber leaves, keep the channel during grace so a
        // quick reconnect can still replay from its ring.
        hub.unsubscribe(1, "agent:s1");
        assert!(hub
            .cleanup_idle(Duration::from_secs(60))
            .is_empty());
        let snapshot = hub.debug_snapshot();
        assert_eq!(snapshot["channelCount"], 1);
        assert_eq!(snapshot["channels"][0]["subscribers"], 0);
        assert!(snapshot["channels"][0]["idleMs"].as_u64().is_some());

        let (tx2, mut rx2) = mpsc::unbounded_channel();
        match hub.subscribe(2, "agent:s1", Some(1), &tx2) {
            AttachResult::Attached { newly_started } => assert!(!newly_started),
            other => panic!("unexpected attach: {other:?}"),
        }
        let replay = rx2.try_recv().expect("replayed delta");
        assert_eq!(replay["seq"], 2);
        hub.unsubscribe(2, "agent:s1");

        // Once idle past the grace period the channel and its source are gone.
        let removed = hub.cleanup_idle(Duration::ZERO);
        assert_eq!(removed, vec!["agent:s1".to_string()]);
        assert_eq!(hub.debug_snapshot()["channelCount"], 0);

        // Resubscribing after cleanup creates a fresh channel and delivers a
        // new snapshot from seq 1, ignoring any stale cursor.
        let (tx3, mut rx3) = mpsc::unbounded_channel();
        match hub.subscribe(3, "agent:s1", Some(99), &tx3) {
            AttachResult::Attached { newly_started } => assert!(newly_started),
            other => panic!("unexpected attach: {other:?}"),
        }
        hub.ensure_channel_snapshot("agent:s1", json!({"type": "connected", "fresh": true}));
        let fresh = rx3.try_recv().expect("fresh snapshot");
        assert_eq!(fresh["seq"], 1);
        assert_eq!(fresh["data"]["fresh"], true);
        assert_eq!(hub.debug_snapshot()["channels"][0]["seq"], 1);
    }

    #[tokio::test]
    async fn cleanup_aborts_source_task_and_blocks_stale_publish() {
        let hub = Arc::new(StreamHub::new());
        let (tx, _rx) = mpsc::unbounded_channel();
        hub.subscribe(1, "sessions:status", None, &tx);
        let token = hub.source_token("sessions:status").unwrap();
        let task = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        hub.register_source_abort("sessions:status", &token, task.abort_handle());
        hub.unsubscribe(1, "sessions:status");
        assert_eq!(
            hub.cleanup_idle(Duration::ZERO),
            vec!["sessions:status".to_string()]
        );
        let error = task.await.expect_err("source task should be cancelled");
        assert!(error.is_cancelled());
        assert!(!hub.publish_for_source("sessions:status", &token, json!({"type": "late"})));
        assert_eq!(hub.debug_snapshot()["channelCount"], 0);

        // A new source for the same channel has a different token: the stale
        // task cannot publish into it even if it races cleanup.
        let (tx2, _rx2) = mpsc::unbounded_channel();
        hub.subscribe(2, "sessions:status", None, &tx2);
        assert!(!hub.publish_for_source("sessions:status", &token, json!({"type": "late"})));
        assert_eq!(hub.debug_snapshot()["channels"][0]["seq"], 0);
    }

    #[test]
    fn debug_snapshot_reports_channel_bookkeeping_and_limits() {
        let hub = StreamHub::new();
        let (tx, _rx) = mpsc::unbounded_channel();
        hub.subscribe(7, "agent:abc", None, &tx);
        hub.ensure_channel_snapshot("agent:abc", json!({"type": "connected"}));
        hub.publish("agent:abc", json!({"type": "delta"}));
        let snapshot = hub.debug_snapshot();
        assert_eq!(snapshot["protocol"], 1);
        assert_eq!(snapshot["limits"]["channels"], MAX_CHANNELS_PER_CONN);
        assert_eq!(snapshot["limits"]["frameBytes"], MAX_FRAME_BYTES);
        assert_eq!(snapshot["limits"]["ringBytes"], AGENT_RING_BYTES);
        assert_eq!(snapshot["limits"]["ringMaxEvents"], RING_MAX_EVENTS);
        assert_eq!(snapshot["limits"]["idleGraceMs"], 60_000);
        assert_eq!(snapshot["channelCount"], 1);
        assert_eq!(snapshot["subscriberCount"], 1);
        let entry = &snapshot["channels"][0];
        assert_eq!(entry["channel"], "agent:abc");
        assert_eq!(entry["seq"], 2);
        assert_eq!(entry["subscribers"], 1);
        assert_eq!(entry["subscriberCount"], 1);
        assert!(entry["ringBytes"].as_u64().unwrap() > 0);
        assert!(entry["ringEvents"].as_u64().unwrap() == 2);
        assert!(entry["ageMs"].as_u64().is_some());
        assert!(entry["idleMs"].is_null());
    }
}
