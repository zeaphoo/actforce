//! One-shot session title generation.
//!
//! The transcript sent to the model is deliberately small: only user and
//! assistant text (never tool payloads or thinking blocks), clipped to a
//! head/tail window of roughly 6000 characters. When no model is configured, or
//! the generation request fails/times out, the route falls back to a short
//! prefix of the first user message so the action always remains useful.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::database::DbPool;
use crate::llm::{self, ResolvedModel};

pub const TRANSCRIPT_CHARS: usize = 6000;
pub const MAX_TITLE_LENGTH: usize = 80;
pub const FALLBACK_TITLE_CHARS: usize = 30;
const TITLE_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const TITLE_MAX_TOKENS: u64 = 256;

const TITLE_SYSTEM_PROMPT: &str =
    "You name chat sessions from a transcript. Reply with the title only.";
const TITLE_PROMPT: &str =
    "Create a concise title for this session based on the conversation above.

Requirements:
- Match the primary language used by the user.
- Describe the user's concrete goal or the outcome, not the act of chatting.
- Use 4-12 words for space-separated languages, or 8-24 characters for CJK text when practical.
- Do not call any tools.
- Return only the title as plain text, with no quotes, label, markdown, or explanation.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleSuggestion {
    pub title: String,
    /// `llm` when produced by a configured model, `fallback` otherwise.
    pub source: &'static str,
    /// Diagnostic for a failed model call; never shown as the title itself.
    pub model_error: Option<String>,
}

impl TitleSuggestion {
    fn from_model(title: String) -> Self {
        Self {
            title,
            source: "llm",
            model_error: None,
        }
    }

    fn fallback(title: String, error: Option<String>) -> Self {
        Self {
            title,
            source: "fallback",
            model_error: error,
        }
    }
}

fn clip(text: &str, max: usize) -> String {
    let mut characters = text.chars();
    let clipped: String = characters.by_ref().take(max).collect();
    if characters.next().is_some() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

fn message_role(entry: &Value) -> Option<&str> {
    let message = entry.get("message").unwrap_or(entry);
    message
        .get("role")
        .and_then(Value::as_str)
        .or_else(|| entry.get("role").and_then(Value::as_str))
}

/// Extract only human-readable text blocks. Tool calls/results and thinking
/// blocks are intentionally ignored so they never leak into a title.
fn message_text(message: &Value) -> String {
    let content = message.get("content").unwrap_or(message);
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    let Some(blocks) = content.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        if let Some(text) = block.get("text").and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                parts.push(text.to_string());
            }
        }
    }
    parts.join("\n")
}

/// Flatten a session into the compact transcript the title model reads.
pub fn build_transcript(entries: &[Value]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for entry in entries {
        let Some(role) = message_role(entry) else {
            continue;
        };
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let message = entry.get("message").unwrap_or(entry);
        let text = message_text(message).trim().to_string();
        if text.is_empty() {
            continue;
        }
        match role {
            "user" => lines.push(format!("User: {}", clip(&text, 800))),
            "assistant" => lines.push(format!("Assistant: {}", clip(&text, 400))),
            _ => {}
        }
    }
    let joined = lines.join("\n\n");
    if joined.chars().count() <= TRANSCRIPT_CHARS || lines.len() < 2 {
        return joined;
    }
    let head_budget = TRANSCRIPT_CHARS * 2 / 5;
    let mut head: Vec<String> = Vec::new();
    let mut used = 8usize; // room for the "[…]" separator and blank lines
    let mut next = 0usize;
    for line in &lines {
        let size = used + line.chars().count() + 2;
        if !head.is_empty() && size > head_budget {
            break;
        }
        head.push(line.clone());
        used = size;
        next += 1;
    }
    let mut tail: Vec<String> = Vec::new();
    for line in lines[next..].iter().rev() {
        let size = used + line.chars().count() + 2;
        if size > TRANSCRIPT_CHARS {
            break;
        }
        tail.insert(0, line.clone());
        used = size;
    }
    [head, vec!["[…]".to_string()], tail].concat().join("\n\n")
}

fn first_user_text(entries: &[Value]) -> String {
    entries
        .iter()
        .find(|entry| message_role(entry) == Some("user"))
        .map(|entry| message_text(entry.get("message").unwrap_or(entry)))
        .unwrap_or_default()
}

/// Local fallback used when no model is configured or a call fails.
pub fn fallback_title(entries: &[Value]) -> String {
    let raw = first_user_text(entries);
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return "New session".to_string();
    }
    let count = cleaned.chars().count();
    if count <= FALLBACK_TITLE_CHARS {
        return cleaned;
    }
    let mut out: String = cleaned
        .chars()
        .take(FALLBACK_TITLE_CHARS.saturating_sub(1))
        .collect();
    out = out.trim_end().to_string();
    out.push('…');
    out
}

fn strip_wrapping_quotes(value: &str) -> String {
    for (start, end) in [
        ('"', '"'),
        ('\'', '\''),
        ('`', '`'),
        ('\u{201c}', '\u{201d}'),
        ('\u{300c}', '\u{300d}'),
        ('\u{300e}', '\u{300f}'),
        ('\u{2018}', '\u{2019}'),
    ] {
        if value.starts_with(start) && value.ends_with(end) && value.chars().count() > 2 {
            return value[start.len_utf8()..value.len() - end.len_utf8()]
                .trim()
                .to_string();
        }
    }
    value.to_string()
}

/// A fenced answer's body. The word after an opening fence on its own line is
/// the info string (```` ```markdown ````, ```` ```plaintext ````), never the
/// title; a one-line fence has none, so its words are the title.
fn fence_body(value: &str) -> Option<&str> {
    let inner = value.strip_prefix("```")?.strip_suffix("```")?;
    if let Some((_, body)) = inner.split_once('\n') {
        return Some(body);
    }
    let trimmed = inner.trim_start();
    for info in ["json", "text", "markdown", "md", "plaintext"] {
        let Some(head) = trimmed.get(..info.len()) else {
            continue;
        };
        if !head.eq_ignore_ascii_case(info) {
            continue;
        }
        let rest = &trimmed[info.len()..];
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            return Some(rest.trim_start());
        }
    }
    Some(inner)
}

/// Normalize a title returned by a model (or supplied with a label/fence).
pub fn parse_title(raw: &str) -> Result<String> {
    let mut value = raw.trim().to_string();
    if let Some(fenced) = fence_body(&value) {
        value = fenced.trim().to_string();
    }
    if value.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<Value>(&value) {
            if let Some(title) = parsed
                .get("title")
                .or_else(|| parsed.get("name"))
                .and_then(Value::as_str)
            {
                value = title.trim().to_string();
            }
        }
    }
    // Only the first non-empty line is the title.
    value = value
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_string();
    let lower = value.to_ascii_lowercase();
    for prefix in ["session title", "title", "标题"] {
        if lower.starts_with(prefix) {
            let rest = &value[prefix.len()..];
            let trimmed_rest = rest.trim_start();
            let labelled = trimmed_rest.starts_with([':', '：', '-', '—'])
                || rest.starts_with(char::is_whitespace);
            if labelled {
                value = trimmed_rest
                    .trim_start_matches(|ch: char| {
                        ch == ':' || ch == '：' || ch == '-' || ch == '—' || ch.is_whitespace()
                    })
                    .to_string();
                break;
            }
        }
    }
    for _ in 0..2 {
        let next = strip_wrapping_quotes(&value);
        if next == value {
            break;
        }
        value = next;
    }
    value = value
        .trim_end_matches(['.', '!', '。', '！'])
        .trim()
        .to_string();
    for _ in 0..2 {
        let next = strip_wrapping_quotes(&value);
        if next == value {
            break;
        }
        value = next;
    }
    value = value
        .trim_end_matches(['.', '!', '。', '！'])
        .trim()
        .to_string();
    value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if !value.chars().any(char::is_alphanumeric) {
        return Err(anyhow!("The model did not return a usable session title"));
    }
    let title: String = value.chars().take(MAX_TITLE_LENGTH).collect();
    let title = title.trim().to_string();
    if title.is_empty() {
        return Err(anyhow!("The model did not return a usable session title"));
    }
    Ok(title)
}

/// Normalize a caller-provided title (for example an accepted suggestion or
/// an undo target) while preserving its wording.
pub fn sanitize_explicit_title(raw: &str) -> Option<String> {
    let cleaned = raw.trim().replace(['\r', '\n', '\t'], " ");
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let title: String = collapsed.chars().take(MAX_TITLE_LENGTH).collect();
    let title = title.trim().to_string();
    (!title.is_empty()).then_some(title)
}

fn value_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    let Some(blocks) = content.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str).is_some_and(|kind| {
            matches!(kind, "text" | "output_text")
        }) {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                if !text.trim().is_empty() {
                    parts.push(text.to_string());
                }
            }
        }
    }
    parts.join("\n")
}

/// Extract the assistant's plain text from a non-streaming provider response.
pub fn extract_completion_text(api: &str, body: &Value) -> String {
    match api {
        "anthropic-messages" => body
            .get("content")
            .map(value_text)
            .unwrap_or_default(),
        "openai-responses" => {
            if let Some(text) = body.get("output_text").and_then(Value::as_str) {
                if !text.trim().is_empty() {
                    return text.to_string();
                }
            }
            let mut parts = Vec::new();
            if let Some(output) = body.get("output").and_then(Value::as_array) {
                for item in output {
                    if let Some(content) = item.get("content") {
                        let text = value_text(content);
                        if !text.trim().is_empty() {
                            parts.push(text);
                        }
                    }
                }
            }
            if !parts.is_empty() {
                return parts.join("\n");
            }
            body.get("choices")
                .and_then(Value::as_array)
                .and_then(|choices| choices.first())
                .and_then(|choice| choice.get("message"))
                .and_then(|message| message.get("content"))
                .map(value_text)
                .unwrap_or_default()
        }
        _ => body
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| {
                choice
                    .get("message")
                    .and_then(|message| message.get("content"))
                    .map(value_text)
                    .or_else(|| choice.get("text").and_then(Value::as_str).map(str::to_string))
            })
            .unwrap_or_default(),
    }
}

fn provider_headers(model: &ResolvedModel) -> Result<reqwest::header::HeaderMap> {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
    let mut headers = HeaderMap::new();
    if let Some(key) = model.api_key.as_deref() {
        headers.insert(
            reqwest::header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|error| anyhow!(error.to_string()))?,
        );
        headers.insert(
            HeaderName::from_static("x-api-key"),
            HeaderValue::from_str(key).map_err(|error| anyhow!(error.to_string()))?,
        );
    }
    for (name, value) in &model.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            headers.insert(name, value);
        }
    }
    if model.api == "anthropic-messages" {
        headers.insert(
            HeaderName::from_static("anthropic-version"),
            HeaderValue::from_static("2023-06-01"),
        );
    }
    Ok(headers)
}

async fn complete_title(model: &ResolvedModel, transcript: &str) -> Result<String> {
    let url = llm::messages_endpoint(&model.api, &model.base_url);
    let headers = provider_headers(model)?;
    let prompt = format!("{transcript}\n\n{TITLE_PROMPT}");
    let max_tokens = model.max_tokens.min(TITLE_MAX_TOKENS).max(32);
    let body = match model.api.as_str() {
        "anthropic-messages" => json!({
            "model": model.model_id,
            "max_tokens": max_tokens,
            "system": TITLE_SYSTEM_PROMPT,
            "messages": [{ "role": "user", "content": prompt }],
            "stream": false,
        }),
        "openai-responses" => json!({
            "model": model.model_id,
            "instructions": TITLE_SYSTEM_PROMPT,
            "input": prompt,
            "max_output_tokens": max_tokens,
            "stream": false,
        }),
        _ => json!({
            "model": model.model_id,
            "messages": [
                { "role": "system", "content": TITLE_SYSTEM_PROMPT },
                { "role": "user", "content": prompt },
            ],
            "max_tokens": max_tokens,
            "stream": false,
        }),
    };
    let client = reqwest::Client::builder()
        .timeout(TITLE_REQUEST_TIMEOUT)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let response = client
        .post(&url)
        .headers(headers)
        .json(&body)
        .send()
        .await
        .context("title model request failed")?;
    let status = response.status();
    let raw = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let snippet = clip(raw.trim(), 200);
        bail!("upstream returned HTTP {}: {}", status.as_u16(), snippet);
    }
    let value: Value = serde_json::from_str(&raw)
        .with_context(|| "title model returned invalid JSON")?;
    let text = extract_completion_text(&model.api, &value);
    if text.trim().is_empty() {
        bail!("title model returned an empty response");
    }
    Ok(text)
}

/// Resolve the session/default model, ask it for a title, and fall back to the
/// first user message when no model exists or the call fails/times out.
pub async fn suggest_title(
    pool: &DbPool,
    entries: &[Value],
    leaf_id: Option<&str>,
) -> Result<TitleSuggestion> {
    let transcript = build_transcript(entries);
    if transcript.trim().is_empty() {
        return Err(anyhow!("The session has no usable text to name"));
    }
    let settings = crate::sessions::resolve_session_settings(entries, leaf_id);
    let (provider, model_id) = match settings.model.as_ref() {
        Some(model) => (Some(model.provider.as_str()), Some(model.model_id.as_str())),
        None => (None, None),
    };
    let selection = match llm::resolve_session_model(pool, provider, model_id).await {
        Ok(selection) => selection,
        Err(error) => {
            tracing::warn!(%error, "session title model unavailable; using fallback title");
            return Ok(TitleSuggestion::fallback(
                fallback_title(entries),
                Some(error.to_string()),
            ));
        }
    };
    let generated = tokio::time::timeout(
        TITLE_REQUEST_TIMEOUT,
        complete_title(&selection.model, &transcript),
    )
    .await;
    let raw = match generated {
        Ok(Ok(raw)) => raw,
        Ok(Err(error)) => {
            tracing::warn!(%error, "session title generation failed; using fallback title");
            return Ok(TitleSuggestion::fallback(
                fallback_title(entries),
                Some(error.to_string()),
            ));
        }
        Err(_) => {
            tracing::warn!("session title generation timed out; using fallback title");
            return Ok(TitleSuggestion::fallback(
                fallback_title(entries),
                Some("title generation timed out".to_string()),
            ));
        }
    };
    match parse_title(&raw) {
        Ok(title) => Ok(TitleSuggestion::from_model(title)),
        Err(error) => {
            tracing::warn!(%error, "session title response was unusable; using fallback title");
            Ok(TitleSuggestion::fallback(
                fallback_title(entries),
                Some(error.to_string()),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn transcript_clips_long_sessions_and_excludes_tool_and_thinking() {
        let mut entries = vec![
            json!({
                "type": "message",
                "message": {"role": "user", "content": format!("first-user {}", "x".repeat(200))}
            }),
            json!({
                "type": "message",
                "message": {
                    "role": "assistant",
                    "content": [
                        {"type": "thinking", "thinking": "secret-thinking"},
                        {"type": "text", "text": "assistant-reply"},
                        {"type": "toolCall", "id": "c1", "name": "read", "arguments": {"path": "secret-tool"}}
                    ]
                }
            }),
            json!({
                "type": "message",
                "message": {
                    "role": "toolResult",
                    "toolCallId": "c1",
                    "content": [{"type": "text", "text": "secret-tool-result"}]
                }
            }),
        ];
        for index in 0..40 {
            entries.push(json!({
                "type": "message",
                "message": {
                    "role": if index % 2 == 0 { "user" } else { "assistant" },
                    "content": format!("line {index} {}", "x".repeat(400))
                }
            }));
        }
        let transcript = build_transcript(&entries);
        assert!(transcript.chars().count() <= TRANSCRIPT_CHARS + 20);
        assert!(transcript.contains("first-user"));
        assert!(transcript.contains("assistant-reply"));
        assert!(transcript.contains("line 39"));
        assert!(transcript.contains("[…]"));
        assert!(!transcript.contains("secret-thinking"));
        assert!(!transcript.contains("secret-tool"));
        assert!(!transcript.contains("secret-tool-result"));
    }

    #[test]
    fn parses_plain_json_fenced_and_quoted_titles() {
        assert_eq!(parse_title("Fix login bug").unwrap(), "Fix login bug");
        assert_eq!(
            parse_title("Title: \"Fix login bug.\"").unwrap(),
            "Fix login bug"
        );
        assert_eq!(
            parse_title("```json\n{\"title\":\"修复登录\"}\n```").unwrap(),
            "修复登录"
        );
        assert_eq!(parse_title("「修复登录」").unwrap(), "修复登录");
        assert_eq!(parse_title("标题：修复登录\n多余说明").unwrap(), "修复登录");
        assert!(parse_title("   ").is_err());
        let long = "a".repeat(120);
        assert_eq!(parse_title(&long).unwrap().chars().count(), MAX_TITLE_LENGTH);
    }

    #[test]
    fn explicit_titles_are_trimmed_and_bounded() {
        assert_eq!(sanitize_explicit_title("  旧标题  \n ").unwrap(), "旧标题");
        assert!(sanitize_explicit_title(" \n ").is_none());
        let long = "题".repeat(100);
        assert_eq!(
            sanitize_explicit_title(&long).unwrap().chars().count(),
            MAX_TITLE_LENGTH
        );
    }

    #[test]
    fn fallback_title_truncates_first_user_message() {
        let entries = vec![json!({
            "type": "message",
            "message": {"role": "user", "content": "请帮我修复登录页面在移动端的跳转问题并补充测试"}
        })];
        let title = fallback_title(&entries);
        assert!(title.chars().count() <= FALLBACK_TITLE_CHARS);
        assert!(title.starts_with("请帮我修复登录"));
        let empty = vec![json!({
            "type": "message",
            "message": {"role": "assistant", "content": [{"type": "thinking", "thinking": "x"}]}
        })];
        assert_eq!(fallback_title(&empty), "New session");
    }

    #[test]
    fn extracts_text_from_all_supported_provider_shapes() {
        assert_eq!(
            extract_completion_text(
                "openai-completions",
                &json!({"choices":[{"message":{"content":"  Fix bug  "}}]})
            )
            .trim(),
            "Fix bug"
        );
        assert_eq!(
            extract_completion_text(
                "openai-completions",
                &json!({"choices":[{"message":{"content":[{"type":"text","text":"Fix bug"}]}}]})
            ),
            "Fix bug"
        );
        assert_eq!(
            extract_completion_text("openai-responses", &json!({"output_text": "Fix bug"})),
            "Fix bug"
        );
        assert_eq!(
            extract_completion_text(
                "openai-responses",
                &json!({"output": [{"content": [{"type": "output_text", "text": "Fix bug"}]}]})
            ),
            "Fix bug"
        );
        assert_eq!(
            extract_completion_text(
                "anthropic-messages",
                &json!({"content": [{"type": "text", "text": "Fix bug"}]})
            ),
            "Fix bug"
        );
    }

    #[tokio::test]
    async fn model_call_reads_non_streaming_completion() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = vec![0u8; 8192];
            let _ = socket.read(&mut buffer).await;
            let body = r#"{"choices":[{"message":{"content":"\"Fix login redirect\""}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let model = ResolvedModel {
            provider_id: "p".into(),
            provider_name: "P".into(),
            model_row_id: "m".into(),
            model_id: "test-model".into(),
            name: "Test".into(),
            api: "openai-completions".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: None,
            auth_type: "none".into(),
            auth_version: 0,
            oauth_token_hash: None,
            auth: Default::default(),
            headers: Default::default(),
            compat: None,
            thinking_level_map: None,
            reasoning: false,
            input: vec!["text".into()],
            context_window: 8192,
            max_tokens: 1024,
            fingerprint: "fp".into(),
        };
        let raw = complete_title(&model, "User: fix login redirect").await.unwrap();
        server.await.unwrap();
        assert_eq!(parse_title(&raw).unwrap(), "Fix login redirect");
    }
}
