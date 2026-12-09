//! In-process fan-out for channel events, plus typing rate limiting.
//!
//! One broadcast channel for the whole workspace. Clients filter by their own
//! subscription and visibility, which keeps the hub free of per-connection
//! state. When the project moves to multiple instances this is the only piece
//! that has to be swapped for Redis/NATS; the wire protocol does not change.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

const CHANNEL_CAPACITY: usize = 256;

pub struct ChannelHub {
    sender: broadcast::Sender<Arc<str>>,
    connections: AtomicUsize,
}

impl Default for ChannelHub {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelHub {
    pub fn new() -> Self {
        let (sender, _) = broadcast::channel(CHANNEL_CAPACITY);
        Self {
            sender,
            connections: AtomicUsize::new(0),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<str>> {
        self.sender.subscribe()
    }

    /// Broadcast a pre-serialized event. Errors only mean "no receivers", which
    /// is normal when nobody is connected.
    pub fn broadcast(&self, payload: Arc<str>) {
        let _ = self.sender.send(payload);
    }

    pub fn connection_opened(&self) {
        self.connections.fetch_add(1, Ordering::Relaxed);
    }

    pub fn connection_closed(&self) {
        self.connections.fetch_sub(1, Ordering::Relaxed);
    }

    pub fn connection_count(&self) -> usize {
        self.connections.load(Ordering::Relaxed)
    }
}

/// Rate limit for `typing.start`: at most one broadcast per
/// `(channel_id, identity_id)` per window. Purely in memory; a restart simply
/// clears it.
pub struct TypingTracker {
    last: Mutex<HashMap<(String, String), Instant>>,
    window: Duration,
}

impl Default for TypingTracker {
    fn default() -> Self {
        Self::new(Duration::from_secs(2))
    }
}

impl TypingTracker {
    pub fn new(window: Duration) -> Self {
        Self {
            last: Mutex::new(HashMap::new()),
            window,
        }
    }

    /// Returns true when this notice should be broadcast.
    pub fn should_broadcast(&self, channel_id: &str, identity_id: &str) -> bool {
        let now = Instant::now();
        let mut last = self.last.lock().expect("typing mutex poisoned");

        // Opportunistic sweep so a long-lived process does not accumulate keys.
        if last.len() > 10_000 {
            last.retain(|_, seen| now.duration_since(*seen) < self.window * 10);
        }

        match last.get(&(channel_id.to_string(), identity_id.to_string())) {
            Some(seen) if now.duration_since(*seen) < self.window => false,
            _ => {
                last.insert((channel_id.to_string(), identity_id.to_string()), now);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn broadcast_reaches_every_receiver() {
        let hub = ChannelHub::new();
        let mut a = hub.subscribe();
        let mut b = hub.subscribe();

        hub.broadcast(Arc::from("{\"type\":\"message.create\"}"));

        assert_eq!(&*a.recv().await.unwrap(), "{\"type\":\"message.create\"}");
        assert_eq!(&*b.recv().await.unwrap(), "{\"type\":\"message.create\"}");
    }

    #[test]
    fn broadcast_without_receivers_is_not_an_error() {
        let hub = ChannelHub::new();
        hub.broadcast(Arc::from("{}"));
    }

    #[test]
    fn typing_is_rate_limited_per_channel_and_identity() {
        let tracker = TypingTracker::new(Duration::from_secs(60));
        assert!(tracker.should_broadcast("ch_1", "ui_1"));
        assert!(!tracker.should_broadcast("ch_1", "ui_1"));
        assert!(tracker.should_broadcast("ch_1", "ui_2"));
        assert!(tracker.should_broadcast("ch_2", "ui_1"));
    }
}
