//! Snowflake IDs, kept from the original teamchat crate.
//!
//! One process only (channels live inside the ActForce server), so a single
//! process-wide generator is enough. The value doubles as the ordering key for
//! channel messages; `next()` also returns it as an i64 so SQLite can sort
//! numerically instead of comparing decimal strings.

use std::sync::Mutex;

const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;
const SEQUENCE_MASK: u64 = 0xFFF;

#[derive(Debug, Clone, Copy, Default)]
struct State {
    last_ms: u64,
    sequence: u64,
}

static STATE: Mutex<State> = Mutex::new(State {
    last_ms: 0,
    sequence: 0,
});

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Generate the next ID. Returns `(decimal string, sort key)`.
pub fn next() -> (String, i64) {
    let mut state = STATE.lock().expect("snowflake mutex poisoned");

    let mut ms = now_ms();
    if ms < state.last_ms {
        // Clock moved backwards; keep IDs monotonic rather than trusting it.
        ms = state.last_ms;
    }

    if ms == state.last_ms {
        state.sequence = (state.sequence + 1) & SEQUENCE_MASK;
        if state.sequence == 0 {
            // Exhausted this millisecond (4096 IDs/ms): wait for the clock.
            while ms <= state.last_ms {
                std::thread::yield_now();
                ms = now_ms();
            }
        }
    } else {
        state.sequence = 0;
    }
    state.last_ms = ms;

    let value = ((ms.saturating_sub(DISCORD_EPOCH_MS)) << 22) | state.sequence;
    (value.to_string(), value as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_monotonic() {
        let mut previous = 0i64;
        for _ in 0..1_000 {
            let (text, value) = next();
            assert_eq!(text, value.to_string());
            assert!(value > previous, "{value} must be > {previous}");
            previous = value;
        }
    }

    #[test]
    fn values_fit_in_signed_64_bits() {
        let (_, value) = next();
        assert!(value > 0);
    }
}
