//! Concrete providers. Mirrors `packages/ai/src/api/*` + the in-tree faux
//! provider (`packages/agent/src/faux.ts`, hoisted here so every crate's tests
//! can reuse it without depending on `pi-agent`).
//!
//! Faux is always available. HTTP providers are enabled by the `providers`
//! feature.

pub mod faux;

#[cfg(feature = "providers")]
pub mod anthropic;

#[cfg(feature = "providers")]
pub mod openai_completions;

#[cfg(feature = "providers")]
pub mod openai_responses;

#[cfg(feature = "providers")]
mod request;

// ---------------------------------------------------------------------------
// Streaming delta batching (shared policy)
// ---------------------------------------------------------------------------

/// Bytes accumulated before a batched text/thinking delta is emitted.
///
/// Every `AssistantMessageEvent` carries a full `partial: Arc<AssistantMessage>`
/// snapshot, so emitting one event per wire delta made a long stream quadratic
/// in the message length: measured, 8000 one-byte deltas cost ~105ms and the
/// scaling was superlinear. Batching keeps per-event work proportional to the
/// *batch* rather than to the whole message so far.
///
/// Channel boundaries always flush (`TextEnd`, `ThinkingEnd`, `ToolCallEnd`,
/// `Done`/`Error`, and a switch between text and thinking), so this changes only
/// how smoothly text appears — never the final message, and never the
/// concatenation of the deltas a consumer sees.
#[cfg(feature = "providers")]
pub(crate) const DELTA_FLUSH_BYTES: usize = 64;

/// Longest a delta may sit unemitted.
///
/// A pure byte threshold would hide output for `DELTA_FLUSH_BYTES / rate` on a
/// slow stream (a model emitting one character per 100ms would show nothing for
/// six seconds). This bounds that: a slow stream flushes on the timer, a fast
/// one on the byte count. 40ms is under three render frames, so it is
/// imperceptible.
#[cfg(feature = "providers")]
pub(crate) const DELTA_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(40);

/// Copilot's dynamic request headers depend on the transcript: whether the
/// current turn is user- or agent-initiated, and whether images are present.
/// Mirrors `api/github-copilot-headers.ts`.
#[cfg(feature = "providers")]
pub(crate) fn copilot_dynamic_headers(
    messages: &[crate::types::Message],
) -> Vec<(String, String)> {
    use crate::types::{Content, Message, UserContent};

    let initiator = match messages.last() {
        Some(Message::User(_)) | None => "user",
        Some(_) => "agent",
    };
    let has_images = messages.iter().any(|message| match message {
        Message::User(user) => matches!(
            &user.content,
            UserContent::Blocks(blocks)
                if blocks.iter().any(|block| matches!(block, Content::Image(_)))
        ),
        Message::ToolResult(result) => result
            .content
            .iter()
            .any(|block| matches!(block, Content::Image(_))),
        _ => false,
    });
    let mut headers = vec![
        ("X-Initiator".to_string(), initiator.to_string()),
        ("Openai-Intent".to_string(), "conversation-edits".to_string()),
    ];
    if has_images {
        headers.push((
            "Copilot-Vision-Request".to_string(),
            "true".to_string(),
        ));
    }
    headers
}
