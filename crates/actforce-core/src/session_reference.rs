//! One session's active branch as the transcript a `#` session reference
//! quotes: the user's messages and each assistant turn's final reply. Tool
//! calls, tool results, thinking, model switches, custom notices and
//! compaction summaries stay out — the quote is the conversation, not the work
//! log that produced it.
//!
//! A session under the caps is quoted whole; over them the quote keeps the
//! beginning and the recent end, with a note saying how many messages are left
//! out between them. The cut works in whole turns, so a question is never kept
//! without the reply it got.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::sessions::{entry_parent_id, entry_type};

/// Messages a quote may carry, and characters it may spend.
pub const TRANSCRIPT_MAX_MESSAGES: usize = 300;
pub const TRANSCRIPT_MAX_CHARS: usize = 40_000;

const USER_LABEL: &str = "User:";
const ASSISTANT_LABEL: &str = "Assistant:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMarkdown {
    /// The transcript: the beginning, the omitted note when cut, the recent end.
    pub markdown: String,
    /// Quotable messages on the branch, the left-out ones included.
    pub message_count: usize,
    /// Quotable messages nowhere in `markdown`; 0 when it all fits.
    pub omitted_messages: usize,
    /// True when anything was omitted or a message text was shortened.
    pub truncated: bool,
}

#[derive(Debug, Clone)]
struct QuotedMessage {
    label: &'static str,
    text: String,
}

/// The ancestor chain from `leaf` back to the session header, newest first.
fn newest_chain<'a>(entries: &'a [Value], leaf: Option<&str>) -> Vec<&'a Value> {
    let by_id: HashMap<&str, &'a Value> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id, entry))
        })
        .collect();
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    let mut current = leaf
        .and_then(|id| by_id.get(id).copied())
        .or_else(|| entries.last());
    while let Some(entry) = current {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            break;
        };
        if !seen.insert(id.to_string()) {
            break;
        }
        chain.push(entry);
        current = entry_parent_id(entry).and_then(|parent| by_id.get(parent.as_str()).copied());
    }
    chain
}

fn message(entry: &Value) -> Option<&Value> {
    if entry_type(entry) != Some("message") {
        return None;
    }
    entry.get("message").filter(|message| message.is_object())
}

/// A user message's text, with images named (their bytes never enter the quote).
fn user_text(message: &Value) -> String {
    let content = message.get("content");
    if let Some(text) = content.and_then(Value::as_str) {
        return text.trim().to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    let mut has_image = false;
    for block in content.and_then(Value::as_array).into_iter().flatten() {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    parts.push(text.to_string());
                }
            }
            Some("image") => has_image = true,
            _ => {}
        }
    }
    if has_image {
        parts.push("[image]".to_string());
    }
    parts.join("\n").trim().to_string()
}

fn assistant_text(message: &Value) -> String {
    let content = message.get("content");
    if let Some(text) = content.and_then(Value::as_str) {
        return text.trim().to_string();
    }
    content
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// The quotable messages of a newest-first chain, returned oldest first: the
/// quote reads in the order the conversation happened.
fn quoted_messages(chain: &[&Value]) -> Vec<QuotedMessage> {
    let mut messages = Vec::new();
    for entry in chain.iter().rev() {
        let Some(message) = message(entry) else {
            continue;
        };
        match message.get("role").and_then(Value::as_str) {
            Some("user") => {
                let text = user_text(message);
                if !text.is_empty() {
                    messages.push(QuotedMessage {
                        label: USER_LABEL,
                        text,
                    });
                }
            }
            Some("assistant") => {
                // A turn that ends in a tool call is not the assistant's reply:
                // its text only narrates the calls the quote leaves out.
                if message.get("stopReason").and_then(Value::as_str) == Some("toolUse") {
                    continue;
                }
                let text = assistant_text(message);
                if !text.is_empty() {
                    messages.push(QuotedMessage {
                        label: ASSISTANT_LABEL,
                        text,
                    });
                }
            }
            // toolResult, system, custom, bashExecution and compaction entries
            // carry no conversation reply.
            _ => {}
        }
    }
    messages
}

/// The quotable messages grouped into turns, as message positions: a turn
/// starts at a user message and runs through the replies up to the next one. An
/// assistant reply with no user message before it opens a turn of its own, so
/// nothing is dropped on the way in.
fn turns_of(messages: &[QuotedMessage]) -> Vec<Vec<usize>> {
    let mut turns: Vec<Vec<usize>> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.label == USER_LABEL || turns.is_empty() {
            turns.push(vec![index]);
        } else if let Some(turn) = turns.last_mut() {
            turn.push(index);
        }
    }
    turns
}

fn omitted_note(count: usize) -> String {
    format!(
        "… {count} {} omitted …",
        if count == 1 { "message" } else { "messages" }
    )
}

/// Cut the given messages so their text fits `room` characters: the shortest
/// first takes all it needs, the rest share what is left. Returns whether any
/// message was shortened.
fn cut_to_fit(rendered: &mut [String], indexes: &[usize], mut room: i64) -> bool {
    let mut shortest_first = indexes.to_vec();
    shortest_first.sort_by_key(|index| rendered[*index].chars().count());
    let mut changed = false;
    for (position, index) in shortest_first.iter().enumerate() {
        let remaining = (shortest_first.len() - position) as i64;
        let share = (room / remaining).max(1);
        let length = rendered[*index].chars().count() as i64;
        if length > share {
            let keep = (share - 1).max(0) as usize;
            rendered[*index] = format!(
                "{}…",
                rendered[*index].chars().take(keep).collect::<String>()
            );
            changed = true;
        }
        room -= rendered[*index].chars().count() as i64;
    }
    changed
}

/// Render a session's active branch as the bounded transcript a `#` reference
/// quotes. `leaf` is the branch to quote; `None` uses the session's newest
/// entry, as every other read path does.
pub fn session_to_markdown(entries: &[Value], leaf: Option<&str>) -> SessionMarkdown {
    session_to_markdown_bounded(entries, leaf, TRANSCRIPT_MAX_MESSAGES, TRANSCRIPT_MAX_CHARS)
}

pub fn session_to_markdown_bounded(
    entries: &[Value],
    leaf: Option<&str>,
    max_messages: usize,
    max_chars: usize,
) -> SessionMarkdown {
    let chain = newest_chain(entries, leaf);
    let messages = quoted_messages(&chain);
    if messages.is_empty() {
        return SessionMarkdown {
            markdown: String::new(),
            message_count: 0,
            omitted_messages: 0,
            truncated: false,
        };
    }
    if max_messages == 0 || max_chars == 0 {
        return SessionMarkdown {
            markdown: String::new(),
            message_count: messages.len(),
            omitted_messages: messages.len(),
            truncated: true,
        };
    }
    let mut rendered: Vec<String> = messages
        .iter()
        .map(|message| {
            let line = format!("{} {}", message.label, message.text);
            // One message may not outgrow the whole quote.
            if line.chars().count() > max_chars {
                format!(
                    "{}…",
                    line.chars()
                        .take(max_chars.saturating_sub(1))
                        .collect::<String>()
                )
            } else {
                line
            }
        })
        .collect();
    let mut per_message_cut = false;
    {
        // Track whether the single-message cap fired so `truncated` is honest.
        for message in &messages {
            let line = format!("{} {}", message.label, message.text);
            if line.chars().count() > max_chars {
                per_message_cut = true;
                break;
            }
        }
    }

    // The beginning, the note where the quote was cut, the recent end.
    let render = |head: &[usize], tail: &[usize], rendered: &[String], cut: bool| -> SessionMarkdown {
        let omitted = messages.len() - head.len() - tail.len();
        let mut pieces: Vec<String> = head.iter().map(|index| rendered[*index].clone()).collect();
        if omitted > 0 {
            pieces.push(omitted_note(omitted));
        }
        pieces.extend(tail.iter().map(|index| rendered[*index].clone()));
        SessionMarkdown {
            markdown: pieces.join("\n\n"),
            message_count: messages.len(),
            omitted_messages: omitted,
            truncated: omitted > 0 || cut,
        }
    };

    // Under both caps the quote is the whole conversation.
    let full_chars: usize = rendered
        .iter()
        .map(|line| line.chars().count())
        .sum::<usize>()
        + messages.len().saturating_sub(1) * 2;
    if messages.len() <= max_messages && full_chars <= max_chars && !per_message_cut {
        return render(&[], &(0..messages.len()).collect::<Vec<_>>(), &rendered, per_message_cut);
    }

    // Over a cap: the beginning and the recent end in whole turns, so no reply
    // loses its question, and the note between them. A message costs its text
    // and the blank line after it; the note's room is set aside up front.
    let turns = turns_of(&messages);
    let note_room = omitted_note(messages.len()).chars().count() as i64 + 4;
    let room = max_chars as i64 - note_room;
    let cost = |turn: &Vec<usize>| -> i64 {
        turn.iter()
            .map(|index| rendered[*index].chars().count() as i64 + 2)
            .sum()
    };
    let mut chars: i64 = 0;
    let mut count: usize = 0;
    let fits =
        |turn: &Vec<usize>, limit_chars: i64, limit_messages: usize, chars: i64, count: usize| {
            chars + cost(turn) <= limit_chars && count + turn.len() <= limit_messages
        };
    // The beginning gets at most a quarter, so the recent end, what a reader
    // quoting a session usually carries on from, keeps most of the room.
    let mut first = 0usize;
    while first + 1 < turns.len() && fits(&turns[first], room / 4, (max_messages / 4).max(1), chars, count) {
        chars += cost(&turns[first]);
        count += turns[first].len();
        first += 1;
    }
    let mut last = turns.len();
    while last > first && fits(&turns[last - 1], room, max_messages, chars, count) {
        last -= 1;
        chars += cost(&turns[last]);
        count += turns[last].len();
    }
    if last == turns.len() {
        // The newest turn does not fit beside the beginning: it comes first.
        first = 0;
        chars = 0;
        count = 0;
        while last > 0 && fits(&turns[last - 1], room, max_messages, chars, count) {
            last -= 1;
            chars += cost(&turns[last]);
            count += turns[last].len();
        }
    }
    if last == turns.len() {
        // The newest turn does not fit even beside nothing: it is quoted alone,
        // its messages cut to share the room.
        let newest: Vec<usize> = turns
            .last()
            .map(|turn| {
                let keep = max_messages.min(turn.len());
                turn[turn.len() - keep..].to_vec()
            })
            .unwrap_or_default();
        let omitted = messages.len() > newest.len();
        let note_cost = if omitted {
            omitted_note(messages.len() - newest.len()).chars().count() as i64 + 4
        } else {
            0
        };
        let budget = max_chars as i64
            - note_cost
            - (newest.len().saturating_sub(1) as i64) * 2;
        let cut = cut_to_fit(&mut rendered, &newest, budget.max(0));
        return render(&[], &newest, &rendered, cut || per_message_cut);
    }
    // What the recent end could not use goes to the beginning.
    while first < last && fits(&turns[first], room, max_messages, chars, count) {
        chars += cost(&turns[first]);
        count += turns[first].len();
        first += 1;
    }
    let head: Vec<usize> = turns[..first].iter().flatten().copied().collect();
    let tail: Vec<usize> = turns[last..].iter().flatten().copied().collect();
    render(&head, &tail, &rendered, per_message_cut)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(id: &str, parent: Option<&str>, role: &str, text: &str) -> Value {
        json!({
            "type": "message",
            "id": id,
            "parentId": parent,
            "message": {
                "role": role,
                "content": [{"type": "text", "text": text}],
                "stopReason": "stop"
            }
        })
    }

    #[test]
    fn quotes_the_conversation_without_the_work_log() {
        let entries = vec![
            entry("u1", None, "user", "How do I run the tests?"),
            json!({
                "type": "message",
                "id": "a1",
                "parentId": "u1",
                "message": {
                    "role": "assistant",
                    "content": [
                        {"type": "thinking", "thinking": "let me look"},
                        {"type": "toolCall", "id": "t1", "name": "bash", "arguments": {"command": "ls"}}
                    ],
                    "stopReason": "toolUse"
                }
            }),
            json!({"type": "message", "id": "r1", "parentId": "a1", "message": {"role": "toolResult", "toolCallId": "t1", "content": [{"type": "text", "text": "files"}]}}),
            json!({"type": "message", "id": "s1", "parentId": "r1", "message": {"role": "system", "content": "secret system text"}}),
            json!({"type": "message", "id": "c1", "parentId": "s1", "message": {"role": "custom", "content": "compaction summary"}}),
            entry("a2", Some("c1"), "assistant", "Run `npm test`."),
        ];
        let markdown = session_to_markdown(&entries, None);
        assert_eq!(
            markdown.markdown,
            "User: How do I run the tests?\n\nAssistant: Run `npm test`."
        );
        assert_eq!(markdown.message_count, 2);
        assert_eq!(markdown.omitted_messages, 0);
        assert!(!markdown.truncated);
    }

    #[test]
    fn an_image_is_named_but_its_bytes_are_left_out() {
        let entries = vec![json!({
            "type": "message",
            "id": "u1",
            "parentId": null,
            "message": {"role": "user", "content": [
                {"type": "text", "text": "What is this?"},
                {"type": "image", "source": {"type": "base64", "data": "AAAA"}}
            ]}
        })];
        assert_eq!(
            session_to_markdown(&entries, None).markdown,
            "User: What is this?\n[image]"
        );
    }

    #[test]
    fn only_the_branch_at_the_leaf_is_quoted() {
        let entries = vec![
            entry("u1", None, "user", "first"),
            entry("a1", Some("u1"), "assistant", "reply one"),
            entry("u2", Some("a1"), "user", "second"),
            entry("a2", Some("u2"), "assistant", "reply two"),
        ];
        assert_eq!(
            session_to_markdown(&entries, Some("a2")).markdown,
            "User: first\n\nAssistant: reply one\n\nUser: second\n\nAssistant: reply two"
        );
        // The older leaf stops at its own reply.
        assert_eq!(
            session_to_markdown(&entries, Some("a1")).markdown,
            "User: first\n\nAssistant: reply one"
        );
    }

    #[test]
    fn empty_sessions_and_empty_branches_have_no_quote() {
        let empty = session_to_markdown(&[], None);
        assert_eq!(empty.markdown, "");
        assert_eq!(empty.message_count, 0);
        assert_eq!(empty.omitted_messages, 0);
        assert!(!empty.truncated);

        let only_tool = vec![json!({
            "type": "message", "id": "a1", "parentId": null,
            "message": {
                "role": "assistant",
                "content": [{"type": "toolCall", "id": "t1", "name": "bash", "arguments": {}}],
                "stopReason": "toolUse"
            }
        })];
        let quote = session_to_markdown(&only_tool, None);
        assert_eq!(quote.markdown, "");
        assert_eq!(quote.message_count, 0);
        assert!(!quote.truncated);
    }

    #[test]
    fn over_the_cap_the_beginning_and_the_recent_end_are_kept_in_turns() {
        let mut entries = Vec::new();
        let mut parent: Option<String> = None;
        for index in 0..40 {
            let user = format!("u{index}");
            let assistant = format!("a{index}");
            entries.push(entry(
                &user,
                parent.as_deref(),
                "user",
                &format!("question {index}"),
            ));
            entries.push(entry(
                &assistant,
                Some(&user),
                "assistant",
                &format!("answer {index}"),
            ));
            parent = Some(assistant);
        }
        // 12 messages: the newest turns fill it, the beginning gets a share.
        let markdown = session_to_markdown_bounded(&entries, None, 12, 100_000);
        assert!(markdown.message_count == 80);
        assert!(markdown.omitted_messages > 0);
        assert!(markdown.truncated);
        assert!(markdown.markdown.contains("question 39"));
        assert!(markdown.markdown.contains("Assistant: answer 39"));
        assert!(markdown.markdown.contains("omitted"));
        // No question is quoted without its answer.
        let lines: Vec<&str> = markdown.markdown.split("\n\n").collect();
        for (index, line) in lines.iter().enumerate() {
            if line.starts_with("User: ") {
                assert!(
                    lines
                        .get(index + 1)
                        .is_some_and(|next| next.starts_with("Assistant: ")),
                    "{line}"
                );
            }
        }
    }

    #[test]
    fn a_character_cap_truncates_and_marks_truncated() {
        let entries = vec![
            entry("u1", None, "user", &"q".repeat(200)),
            entry("a1", Some("u1"), "assistant", &"a".repeat(200)),
        ];
        let markdown = session_to_markdown_bounded(&entries, None, 50, 120);
        assert!(markdown.truncated);
        assert!(markdown.markdown.chars().count() <= 120);
        assert!(markdown.markdown.contains('…'));

        // A single message longer than the cap is clipped as well.
        let long = vec![entry("u1", None, "user", &"x".repeat(500))];
        let quote = session_to_markdown_bounded(&long, None, 10, 80);
        assert!(quote.truncated);
        assert!(quote.markdown.chars().count() <= 80);
    }
}
