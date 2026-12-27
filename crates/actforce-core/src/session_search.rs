//! Server-side full-text search across session titles and user/assistant text.
//!
//! Ported and simplified from Pi Star's `session_search.rs` onto ActForce's
//! `SessionInfo` / v3 JSONL layout. The session files remain the source of
//! truth; the bounded per-file cache is only an mtime+size keyed optimisation.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use once_cell::sync::Lazy;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::sessions::codec::{entry_id, entry_type};
use crate::sessions::repo_ops::{SessionInfo, DEFAULT_NO_MESSAGES};

const MAX_FILES: usize = 500;
const MAX_RESULTS: usize = 30;
const MAX_QUERY_CHARS: usize = 200;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LINE_CHARS: usize = 1024 * 1024;
const TIME_BUDGET: Duration = Duration::from_secs(3);
// 32 Mi characters plus the per-message and per-block allowance below. The
// newest sessions are the ones every keystroke reuses, so eviction follows the
// listing's `modified` order rather than insertion order.
const CACHE_TEXT_CHARS: usize = 32 * 1024 * 1024;

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSearchHit {
    pub session_id: String,
    pub title: String,
    pub entry_id: Option<String>,
    pub block_index: Option<usize>,
    pub role: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub title_match: bool,
    pub before: String,
    #[serde(rename = "match")]
    pub match_text: String,
    pub after: String,
    pub snippet: String,
    pub modified: String,
    pub updated_at: String,
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSearchResponse {
    pub query: String,
    pub results: Vec<SessionSearchHit>,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
struct SearchBlock {
    block_index: usize,
    text: String,
}

#[derive(Debug, Clone)]
struct SearchMessage {
    entry_id: Option<String>,
    role: String,
    blocks: Vec<SearchBlock>,
}

impl SearchMessage {
    fn text(&self) -> String {
        if self.blocks.len() == 1 {
            return self.blocks[0].text.clone();
        }
        self.blocks
            .iter()
            .map(|block| block.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone)]
struct CachedSession {
    size: u64,
    mtime: Option<SystemTime>,
    modified: String,
    text_chars: usize,
    messages: Arc<Vec<SearchMessage>>,
    capped: bool,
}

#[derive(Default)]
struct SearchCache {
    sessions: HashMap<String, CachedSession>,
    text_chars: usize,
}

static CACHE: Lazy<Mutex<SearchCache>> = Lazy::new(|| Mutex::new(SearchCache::default()));

fn file_stamp(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()))
}

fn drop_cached(cache: &mut SearchCache, path: &str) {
    if let Some(entry) = cache.sessions.remove(path) {
        cache.text_chars = cache.text_chars.saturating_sub(entry.text_chars);
    }
}

fn prune_cache(live: &HashSet<String>) {
    let mut cache = CACHE.lock().expect("search cache poisoned");
    let stale: Vec<String> = cache
        .sessions
        .keys()
        .filter(|path| !live.contains(*path))
        .cloned()
        .collect();
    for path in stale {
        drop_cached(&mut cache, &path);
    }
}

fn cached_scan(path: &str, stamp: Option<(u64, Option<SystemTime>)>) -> Option<CachedSession> {
    let mut cache = CACHE.lock().expect("search cache poisoned");
    let Some(stamp) = stamp else {
        drop_cached(&mut cache, path);
        return None;
    };
    let entry = cache.sessions.get(path)?;
    if entry.size != stamp.0 || entry.mtime != stamp.1 {
        drop_cached(&mut cache, path);
        return None;
    }
    Some(entry.clone())
}

fn remember_messages(
    path: &str,
    stamp: (u64, Option<SystemTime>),
    modified: &str,
    messages: Vec<SearchMessage>,
    capped: bool,
) {
    let text_chars = messages.iter().fold(0usize, |total, message| {
        total
            .saturating_add(64)
            .saturating_add(message.entry_id.as_ref().map_or(0, String::len))
            .saturating_add(message.blocks.iter().fold(0usize, |sum, block| {
                sum.saturating_add(16)
                    .saturating_add(block.text.chars().count())
            }))
    });
    if text_chars > CACHE_TEXT_CHARS {
        return;
    }

    let mut cache = CACHE.lock().expect("search cache poisoned");
    let existing = cache.sessions.get(path).map_or(0, |entry| entry.text_chars);
    let projected = cache
        .text_chars
        .saturating_sub(existing)
        .saturating_add(text_chars);
    if projected > CACHE_TEXT_CHARS {
        // Only sessions older than this one may be dropped: a newer session
        // dropped now would be read again on the next keystroke.
        let mut older: Vec<(String, String, usize)> = cache
            .sessions
            .iter()
            .filter(|(candidate, entry)| {
                candidate.as_str() != path && entry.modified.as_str() < modified
            })
            .map(|(candidate, entry)| (candidate.clone(), entry.modified.clone(), entry.text_chars))
            .collect();
        older.sort_by(|left, right| left.1.cmp(&right.1));
        let mut needed = projected - CACHE_TEXT_CHARS;
        let mut count = 0;
        while count < older.len() && needed > 0 {
            needed = needed.saturating_sub(older[count].2);
            count += 1;
        }
        if needed > 0 {
            return;
        }
        for (candidate, _, _) in older.into_iter().take(count) {
            drop_cached(&mut cache, &candidate);
        }
    }
    drop_cached(&mut cache, path);
    cache.text_chars = cache.text_chars.saturating_add(text_chars);
    cache.sessions.insert(
        path.to_string(),
        CachedSession {
            size: stamp.0,
            mtime: stamp.1,
            modified: modified.to_string(),
            text_chars,
            messages: Arc::new(messages),
            capped,
        },
    );
}

#[derive(Default)]
struct ScanFlags {
    truncated: bool,
    capped: bool,
}

fn text_blocks(content: Option<&Value>) -> Vec<SearchBlock> {
    let blocks: Vec<Value> = match content {
        Some(Value::String(text)) => vec![serde_json::json!({"type": "text", "text": text})],
        Some(Value::Array(blocks)) => blocks.clone(),
        _ => Vec::new(),
    };
    blocks
        .into_iter()
        .enumerate()
        .filter_map(|(block_index, block)| {
            if block.get("type").and_then(Value::as_str) != Some("text") {
                return None;
            }
            let text = block.get("text").and_then(Value::as_str)?;
            (!text.is_empty()).then(|| SearchBlock {
                block_index,
                text: text.to_string(),
            })
        })
        .collect()
}

fn read_messages(path: &str, deadline: Instant, flags: &mut ScanFlags) -> Vec<SearchMessage> {
    let Ok(file) = File::open(path) else {
        flags.truncated = true;
        return Vec::new();
    };
    let size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    flags.capped = size > MAX_FILE_BYTES;
    let mut reader = BufReader::new(file.take(MAX_FILE_BYTES));
    let mut line = Vec::new();
    let mut messages = Vec::new();

    loop {
        if Instant::now() >= deadline {
            flags.truncated = true;
            break;
        }
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => {
                flags.truncated = true;
                break;
            }
        }
        if line.len() > MAX_LINE_CHARS {
            flags.truncated = true;
            continue;
        }
        let Ok(entry) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if entry_type(&entry) != Some("message") {
            continue;
        }
        let message = entry.get("message").unwrap_or(&entry);
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let blocks = text_blocks(message.get("content"));
        if blocks.is_empty() {
            continue;
        }
        messages.push(SearchMessage {
            entry_id: entry_id(&entry),
            role: role.to_string(),
            blocks,
        });
    }
    messages
}

/// Whitespace separates terms and every term must appear somewhere in the
/// session; a double-quoted run stays one exact phrase. A quote opens a phrase
/// only at the start of a term, so `foo"bar` stays literal; an unclosed quote
/// reads to the end of the query.
pub fn parse_terms(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for ch in query.chars() {
        if ch == '"' && (quoted || current.is_empty()) {
            if quoted && !current.is_empty() {
                terms.push(std::mem::take(&mut current));
            }
            if quoted {
                current.clear();
            }
            quoted = !quoted;
        } else if !quoted && ch.is_whitespace() {
            if !current.is_empty() {
                terms.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        terms.push(current);
    }
    let mut unique = Vec::with_capacity(terms.len());
    for term in terms {
        if !unique.contains(&term) {
            unique.push(term);
        }
    }
    unique
}

fn escape_terms(terms: &[String]) -> Result<Vec<Regex>, regex::Error> {
    terms
        .iter()
        .map(|term| Regex::new(&format!("(?i){}", regex::escape(term))))
        .collect()
}

fn fold_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn chars_before(text: &str, end: usize, max: usize) -> (usize, bool) {
    let mut start = end;
    for _ in 0..max {
        let Some((index, _)) = text[..start].char_indices().next_back() else {
            return (0, false);
        };
        start = index;
    }
    (start, start > 0)
}

fn chars_after(text: &str, start: usize, max: usize) -> (usize, bool) {
    let mut end = start;
    for _ in 0..max {
        let Some(ch) = text[end..].chars().next() else {
            return (end, false);
        };
        end += ch.len_utf8();
    }
    (end, end < text.len())
}

fn context_snippet(
    text: &str,
    start: usize,
    end: usize,
) -> (String, String, String, String) {
    let (before_start, more_before) = chars_before(text, start, 80);
    let before = fold_whitespace(&text[before_start..start]);
    let before = if more_before {
        format!("...{before}")
    } else {
        before
    };
    let (after_end, more_after) = chars_after(text, end, 80);
    let mut after = fold_whitespace(&text[end..after_end]);
    if more_after {
        after.push_str("...");
    }
    let match_text = fold_whitespace(&text[start..end]);
    let mut snippet = fold_whitespace(&text[before_start..after_end]);
    if more_before {
        snippet.insert_str(0, "...");
    }
    if more_after {
        snippet.push_str("...");
    }
    (before, match_text, after, snippet)
}

fn snippet(
    text: &str,
    start: usize,
    end: usize,
    blocks: &[SearchBlock],
) -> (usize, String, String, String, String) {
    let mut block_offset = 0usize;
    let mut block_index = blocks.first().map_or(0, |block| block.block_index);
    for block in blocks {
        let block_end = block_offset.saturating_add(block.text.len());
        if start <= block_end {
            block_index = block.block_index;
            break;
        }
        block_offset = block_end.saturating_add(1);
    }
    let (before, match_text, after, snippet_text) = context_snippet(text, start, end);
    (block_index, before, match_text, after, snippet_text)
}

fn search_title(session: &SessionInfo) -> String {
    if let Some(name) = session.name.as_deref().map(str::trim) {
        if !name.is_empty() {
            return name.to_string();
        }
    }
    let first = session.first_message.trim();
    if first.is_empty() || first == DEFAULT_NO_MESSAGES {
        String::new()
    } else {
        first.to_string()
    }
}

fn hit_base(session: &SessionInfo, title: String) -> SessionSearchHit {
    SessionSearchHit {
        session_id: session.id.clone(),
        title,
        entry_id: None,
        block_index: None,
        role: None,
        title_match: false,
        before: String::new(),
        match_text: String::new(),
        after: String::new(),
        snippet: String::new(),
        modified: session.modified.clone(),
        updated_at: session.modified.clone(),
        cwd: session.cwd.clone(),
        project_id: session.project_id.clone(),
        project_name: session.project_name.clone(),
    }
}

struct Matcher<'a> {
    session: &'a SessionInfo,
    title: String,
    patterns: &'a [Regex],
    first_hit: Option<(usize, String, String, String, String, Option<String>, String)>,
    pending: Vec<usize>,
}

impl<'a> Matcher<'a> {
    fn new(session: &'a SessionInfo, title: String, patterns: &'a [Regex]) -> Self {
        Self {
            session,
            title,
            patterns,
            first_hit: None,
            pending: (1..patterns.len()).collect(),
        }
    }

    /// Returns true when the first term has a hit and every other term has been
    /// seen somewhere in the session.
    fn step(&mut self, message: &SearchMessage) -> bool {
        let text = message.text();
        for index in self.pending.clone() {
            if self.patterns[index].is_match(&text) {
                self.pending.retain(|pending| *pending != index);
            }
        }
        if self.first_hit.is_none() {
            if let Some(found) = self.patterns[0].find(&text) {
                let (block_index, before, match_text, after, snippet_text) =
                    snippet(&text, found.start(), found.end(), &message.blocks);
                self.first_hit = Some((
                    block_index,
                    before,
                    match_text,
                    after,
                    snippet_text,
                    message.entry_id.clone(),
                    message.role.clone(),
                ));
            }
        }
        self.first_hit.is_some() && self.pending.is_empty()
    }

    fn result(self) -> Option<SessionSearchHit> {
        let (block_index, before, match_text, after, snippet_text, entry_id, role) =
            self.first_hit?;
        if !self.pending.is_empty() {
            return None;
        }
        let mut hit = hit_base(self.session, self.title);
        hit.entry_id = entry_id;
        hit.block_index = Some(block_index);
        hit.role = Some(role);
        hit.before = before;
        hit.match_text = match_text;
        hit.after = after;
        hit.snippet = snippet_text;
        Some(hit)
    }
}

fn title_hit(session: &SessionInfo, title: &str, patterns: &[Regex]) -> Option<SessionSearchHit> {
    if title.is_empty() || !patterns.iter().all(|pattern| pattern.is_match(title)) {
        return None;
    }
    let found = patterns[0].find(title)?;
    let (before, match_text, after, snippet_text) =
        context_snippet(title, found.start(), found.end());
    let mut hit = hit_base(session, title.to_string());
    hit.title_match = true;
    hit.before = before;
    hit.match_text = match_text;
    hit.after = after;
    hit.snippet = snippet_text;
    Some(hit)
}

pub fn search_sessions(
    sessions: Vec<SessionInfo>,
    query: &str,
) -> Result<SessionSearchResponse, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(SessionSearchResponse {
            query: String::new(),
            results: Vec::new(),
            truncated: false,
        });
    }
    if query.chars().count() > MAX_QUERY_CHARS {
        return Err(format!(
            "Search query exceeds {MAX_QUERY_CHARS} characters"
        ));
    }
    let mut terms = parse_terms(query);
    if terms.is_empty() {
        terms = vec![query.to_string()];
    }
    let patterns = escape_terms(&terms).map_err(|error| error.to_string())?;

    let deadline = Instant::now() + TIME_BUDGET;
    let mut candidates: Vec<SessionInfo> = sessions
        .into_iter()
        .filter(|session| !session.path.is_empty())
        .collect();
    candidates.sort_by(|left, right| right.modified.cmp(&left.modified));

    let scoped: Vec<SessionInfo> = candidates.iter().take(MAX_FILES).cloned().collect();
    let live: HashSet<String> = scoped.iter().map(|session| session.path.clone()).collect();
    prune_cache(&live);

    let mut response = SessionSearchResponse {
        query: query.to_string(),
        results: Vec::new(),
        truncated: candidates.len() > scoped.len(),
    };

    for session in scoped {
        if response.results.len() >= MAX_RESULTS || Instant::now() >= deadline {
            response.truncated = true;
            break;
        }
        let title = search_title(&session);
        let mut matcher = Matcher::new(&session, title.clone(), &patterns);
        let stamp = file_stamp(Path::new(&session.path));
        let cached = cached_scan(&session.path, stamp);
        let mut found = false;
        let mut tail_unread = false;

        if let Some(cached) = cached {
            tail_unread = cached.capped;
            for message in cached.messages.iter() {
                if Instant::now() >= deadline {
                    response.truncated = true;
                    break;
                }
                if matcher.step(message) {
                    found = true;
                    break;
                }
            }
        } else if let Some(stamp) = stamp {
            let mut flags = ScanFlags::default();
            let messages = read_messages(&session.path, deadline, &mut flags);
            tail_unread = flags.capped;
            if flags.truncated {
                response.truncated = true;
            }
            for message in &messages {
                if Instant::now() >= deadline {
                    response.truncated = true;
                    break;
                }
                if matcher.step(message) {
                    found = true;
                    break;
                }
            }
            if !flags.truncated {
                // The stamp was taken before the read: an append that lands
                // during it belongs to the next scan, not to this cache entry.
                remember_messages(
                    &session.path,
                    stamp,
                    &session.modified,
                    messages,
                    flags.capped,
                );
            }
        } else {
            response.truncated = true;
        }

        if found {
            if let Some(hit) = matcher.result() {
                response.results.push(hit);
            }
        } else if tail_unread {
            response.truncated = true;
        }

        if !found && Instant::now() < deadline {
            if let Some(hit) = title_hit(&session, &title, &patterns) {
                response.results.push(hit);
            }
        }
    }

    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn session(path: &str, name: Option<&str>, first: &str, modified: &str) -> SessionInfo {
        SessionInfo {
            path: path.into(),
            id: path.into(),
            cwd: "/tmp/project".into(),
            name: name.map(str::to_owned),
            created: modified.into(),
            modified: modified.into(),
            message_count: 0,
            first_message: first.into(),
            details_pending: None,
            parent_session_id: None,
            relation: None,
            project_id: None,
            project_name: None,
            project_root: None,
            backend: "quickpi".into(),
            running: false,
            subagent_status: None,
            model: None,
            thinking_level: None,
            tool_selection: None,
            autonomy_role: None,
        }
    }

    fn fixture(entries: &[Value]) -> (tempfile::TempDir, SessionInfo) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let mut file = File::create(&path).unwrap();
        writeln!(
            file,
            "{}",
            serde_json::to_string(&serde_json::json!({
                "type": "session", "version": 3, "id": "session-1",
                "timestamp": "2026-01-01T00:00:00.000Z", "cwd": "/tmp/project"
            }))
            .unwrap()
        )
        .unwrap();
        for entry in entries {
            writeln!(file, "{}", serde_json::to_string(entry).unwrap()).unwrap();
        }
        let mut info = session(&path.to_string_lossy(), None, "first", "2026-01-01");
        info.id = "session-1".into();
        (dir, info)
    }

    fn message(id: &str, role: &str, content: Value) -> Value {
        serde_json::json!({
            "type": "message",
            "id": id,
            "parentId": null,
            "message": {"role": role, "content": content}
        })
    }

    #[test]
    fn matches_session_title_and_reports_title_hit() {
        let (_dir, info) = fixture(&[message("u1", "user", serde_json::json!("body only"))]);
        let mut info = info;
        info.name = Some("Weekly Planning Notes".into());
        let response = search_sessions(vec![info.clone()], "notes weekly").unwrap();
        assert_eq!(response.query, "notes weekly");
        let hit = &response.results[0];
        assert!(hit.title_match);
        assert_eq!(hit.session_id, "session-1");
        assert_eq!(hit.title, "Weekly Planning Notes");
        assert!(hit.entry_id.is_none());
        assert!(hit.block_index.is_none());
        assert!(hit.role.is_none());
        assert_eq!(hit.match_text, "Notes");
        assert!(hit.snippet.contains("Planning Notes"));
        assert!(!response.truncated);

        // A term present only in the body does not combine with a title hit.
        assert!(search_sessions(vec![info], "weekly body")
            .unwrap()
            .results
            .is_empty());
    }

    #[test]
    fn falls_back_to_first_message_as_title() {
        let (_dir, info) = fixture(&[message("u1", "user", serde_json::json!("hello needle world"))]);
        let mut info = info;
        info.name = None;
        let hit = search_sessions(vec![info], "hello needle")
            .unwrap()
            .results
            .remove(0);
        // The body hit wins over the title fallback, and reports the message.
        assert!(!hit.title_match);
        assert_eq!(hit.entry_id.as_deref(), Some("u1"));
        assert_eq!(hit.role.as_deref(), Some("user"));
    }

    #[test]
    fn finds_message_text_skips_thinking_and_tool_blocks_and_tracks_block_index() {
        let (_dir, info) = fixture(&[
            message("u1", "user", serde_json::json!("first question")),
            message(
                "a1",
                "assistant",
                serde_json::json!([
                    {"type": "thinking", "thinking": "secret chain"},
                    {"type": "toolCall", "id": "c1", "name": "read", "arguments": {}},
                    {"type": "text", "text": "the visible NEEDLE answer"}
                ]),
            ),
            message(
                "a2",
                "assistant",
                serde_json::json!([
                    {"type": "text", "text": "first paragraph"},
                    {"type": "text", "text": "second needle paragraph"}
                ]),
            ),
        ]);
        let response = search_sessions(vec![info.clone()], "needle").unwrap();
        assert_eq!(response.results.len(), 1);
        let hit = &response.results[0];
        assert!(!hit.title_match);
        assert_eq!(hit.entry_id.as_deref(), Some("a1"));
        assert_eq!(hit.block_index, Some(2));
        assert_eq!(hit.role.as_deref(), Some("assistant"));
        assert_eq!(hit.match_text, "NEEDLE");
        assert!(hit.snippet.contains("visible NEEDLE answer"));

        // Non-text blocks and non-text entry types are not searchable.
        assert!(search_sessions(vec![info.clone()], "secret")
            .unwrap()
            .results
            .is_empty());
        assert!(search_sessions(vec![info], "read")
            .unwrap()
            .results
            .is_empty());

        let response = search_sessions(
            vec![session("/tmp/none", None, "", "2026-01-01")],
            "needle",
        )
        .unwrap();
        assert!(response.results.is_empty());
    }

    #[test]
    fn parses_quoted_phrases_and_multi_term_queries() {
        assert_eq!(parse_terms("alpha beta"), vec!["alpha", "beta"]);
        assert_eq!(parse_terms("alpha\u{3000}beta"), vec!["alpha", "beta"]);
        assert_eq!(
            parse_terms("\"alpha beta\" gamma"),
            vec!["alpha beta", "gamma"]
        );
        assert_eq!(parse_terms("foo\"bar"), vec!["foo\"bar"]);
        assert_eq!(parse_terms("\"alpha beta"), vec!["alpha beta"]);
        assert_eq!(parse_terms("\"\""), Vec::<String>::new());

        let (_dir, info) = fixture(&[
            message("u1", "user", serde_json::json!("alpha first")),
            message("a1", "assistant", serde_json::json!("then BETA")),
            message("u2", "user", serde_json::json!("a quoted phrase here")),
        ]);

        // Terms may be spread across messages, and the first term picks the snippet.
        let hit = search_sessions(vec![info.clone()], "alpha beta")
            .unwrap()
            .results
            .remove(0);
        assert_eq!(hit.match_text, "alpha");
        assert_eq!(hit.entry_id.as_deref(), Some("u1"));

        // A quoted phrase must be contiguous; a broken phrase does not match.
        let hit = search_sessions(vec![info.clone()], "\"quoted phrase\"")
            .unwrap()
            .results
            .remove(0);
        assert_eq!(hit.match_text, "quoted phrase");
        assert_eq!(hit.block_index, Some(0));
        assert!(search_sessions(vec![info], "\"alpha first beta\"")
            .unwrap()
            .results
            .is_empty());
    }

    #[test]
    fn unicode_queries_and_snippets_are_safe() {
        let (_dir, info) = fixture(&[
            message(
                "u1",
                "user",
                serde_json::json!(format!(
                    "{}中文 NEEDLE 内容{}",
                    "前".repeat(120),
                    "后".repeat(120)
                )),
            ),
        ]);
        let response = search_sessions(vec![info.clone()], "\"中文 needle\"").unwrap();
        assert_eq!(response.results.len(), 1);
        let hit = &response.results[0];
        assert_eq!(hit.match_text, "中文 NEEDLE");
        assert!(hit.before.starts_with("..."));
        assert!(hit.after.ends_with("..."));
        assert!(hit.snippet.contains("中文 NEEDLE"));
        assert_eq!(hit.block_index, Some(0));

        assert_eq!(
            search_sessions(vec![info], "内容")
                .unwrap()
                .results[0]
                .match_text,
            "内容"
        );
    }

    #[test]
    fn tolerates_corrupt_lines_and_reports_truncation_and_no_results() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corrupt.jsonl");
        let mut file = File::create(&path).unwrap();
        writeln!(file, "{{\"type\":\"session\",\"broken").unwrap();
        writeln!(
            file,
            "{}",
            serde_json::json!({"type":"message","id":"u1","message":{"role":"user","content":"recover needle"}})
        )
        .unwrap();
        writeln!(file, "not json").unwrap();
        let info = session(&path.to_string_lossy(), None, "", "2026-01-01");
        let response = search_sessions(vec![info.clone()], "needle").unwrap();
        assert_eq!(response.results.len(), 1);
        assert_eq!(response.results[0].entry_id.as_deref(), Some("u1"));
        assert!(search_sessions(vec![info], "absent").unwrap().results.is_empty());

        // Missing files mark the result as truncated.
        let missing = session("/definitely/missing/session.jsonl", None, "", "2026-01-01");
        assert!(search_sessions(vec![missing], "needle").unwrap().truncated);

        // Result cap.
        let mut many = Vec::new();
        for index in 0..31 {
            many.push(session(
                &path.to_string_lossy(),
                None,
                "",
                &format!("2026-01-{index:02}"),
            ));
        }
        let capped = search_sessions(many, "needle").unwrap();
        assert_eq!(capped.results.len(), MAX_RESULTS);
        assert!(capped.truncated);

        // Candidate file cap.
        let mut too_many = Vec::new();
        for index in 0..(MAX_FILES + 1) {
            too_many.push(session(
                &path.to_string_lossy(),
                None,
                "",
                &format!("2026-01-{:03}", index % 28 + 1),
            ));
        }
        assert!(search_sessions(too_many, "absent").unwrap().truncated);

        // Over-long queries are rejected.
        let long = "x".repeat(MAX_QUERY_CHARS + 1);
        assert!(search_sessions(Vec::new(), &long).is_err());
    }

    #[test]
    fn caches_unchanged_scans_and_invalidates_after_append() {
        let (dir, info) = fixture(&[message("u1", "user", serde_json::json!("before needle"))]);
        assert_eq!(
            search_sessions(vec![info.clone()], "needle")
                .unwrap()
                .results
                .len(),
            1
        );
        assert!(search_sessions(vec![info.clone()], "absent")
            .unwrap()
            .results
            .is_empty());
        assert!(search_sessions(vec![info.clone()], "absent")
            .unwrap()
            .results
            .is_empty());

        let path = dir.path().join("session.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(
            file,
            "{}",
            serde_json::to_string(&message(
                "a1",
                "assistant",
                serde_json::json!("later needle"),
            ))
            .unwrap()
        )
        .unwrap();
        let hit = search_sessions(vec![info], "later")
            .unwrap()
            .results
            .remove(0);
        assert_eq!(hit.entry_id.as_deref(), Some("a1"));
    }
}
