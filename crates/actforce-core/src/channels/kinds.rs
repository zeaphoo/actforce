//! Channel-kind capabilities.
//!
//! Kinds are validated in Rust (the database deliberately has no CHECK), so this
//! module is the single source of truth for what a kind accepts and how it is
//! presented. `GET /api/channel-kinds` exposes the same data so clients never
//! branch on `kind` themselves.
//!
//! Only kinds that are implemented today are listed here. New kinds (forum,
//! media, voice, stage, support, ...) add a row to [`capabilities`] when their
//! behaviour lands — the matrix in `openspec/changes/add-channel-threads` is the
//! target, not a promise that every kind exists yet.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::channels::models::ChannelKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMessagePolicy {
    /// Messages may be posted on the channel timeline.
    Allowed,
    /// The timeline stays empty; messages must go into a thread.
    ThreadsOnly,
    /// The channel accepts no messages at all.
    Forbidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadPolicy {
    Public,
    Private,
    /// Threads are content units (a title, an empty channel timeline).
    Posts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    Timeline,
    ThreadList,
    Gallery,
    VoiceRoom,
    Stage,
    Grouping,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct KindCapabilities {
    pub channel_messages: ChannelMessagePolicy,
    /// Empty means the kind does not support threads at all.
    pub threads: &'static [ThreadPolicy],
    pub presentation: Presentation,
}

const NO_THREADS: &[ThreadPolicy] = &[];
/// Discussion branches: opened from a message, the timeline still shows it.
const DISCUSSION_THREADS: &[ThreadPolicy] = &[ThreadPolicy::Public, ThreadPolicy::Private];
/// Content units: a title, an empty channel timeline, one ticket/post per thread.
const POSTS: &[ThreadPolicy] = &[ThreadPolicy::Posts];

pub fn capabilities(kind: ChannelKind) -> KindCapabilities {
    match kind {
        ChannelKind::Chat => KindCapabilities {
            channel_messages: ChannelMessagePolicy::Allowed,
            threads: DISCUSSION_THREADS,
            presentation: Presentation::Timeline,
        },
        ChannelKind::Dm | ChannelKind::GroupDm => KindCapabilities {
            channel_messages: ChannelMessagePolicy::Allowed,
            threads: NO_THREADS,
            presentation: Presentation::Timeline,
        },
        ChannelKind::Category => KindCapabilities {
            channel_messages: ChannelMessagePolicy::Forbidden,
            threads: NO_THREADS,
            presentation: Presentation::Grouping,
        },
        ChannelKind::Support => KindCapabilities {
            channel_messages: ChannelMessagePolicy::ThreadsOnly,
            threads: POSTS,
            presentation: Presentation::ThreadList,
        },
    }
}

pub fn accepts_channel_messages(kind: ChannelKind) -> bool {
    capabilities(kind).channel_messages == ChannelMessagePolicy::Allowed
}

pub fn allows_threads(kind: ChannelKind) -> bool {
    !capabilities(kind).threads.is_empty()
}

pub fn allows_public_threads(kind: ChannelKind) -> bool {
    capabilities(kind)
        .threads
        .iter()
        .any(|policy| matches!(policy, ThreadPolicy::Public | ThreadPolicy::Posts))
}

pub fn allows_private_threads(kind: ChannelKind) -> bool {
    capabilities(kind)
        .threads
        .iter()
        .any(|policy| matches!(policy, ThreadPolicy::Private))
}

// ---------------------------------------------------------------------------
// Per-kind settings (`channels.settings`)
// ---------------------------------------------------------------------------

/// Settings for `chat` channels. Field names are the wire contract; unknown
/// fields are rejected so typos fail loudly instead of being dropped.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatSettings {
    pub slowmode_secs: Option<u32>,
    pub nsfw: Option<bool>,
    pub default_auto_archive_minutes: Option<i64>,
}

/// `dm` / `group_dm` / `category` take no settings at all.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmptySettings {}

/// Validate `channels.settings` for a kind. Returns a human-readable reason on
/// failure so the route can surface which field is wrong.
pub fn validate_settings(kind: ChannelKind, value: &Value) -> Result<(), String> {
    if !value.is_object() {
        return Err("settings must be a JSON object".to_string());
    }
    match kind {
        ChannelKind::Chat => {
            let parsed: ChatSettings =
                serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
            if let Some(secs) = parsed.slowmode_secs {
                if secs > 21_600 {
                    return Err("slowmode_secs must be <= 21600".to_string());
                }
            }
            if let Some(minutes) = parsed.default_auto_archive_minutes {
                if !AUTO_ARCHIVE_CHOICES.contains(&minutes) {
                    return Err(format!(
                        "default_auto_archive_minutes must be one of {AUTO_ARCHIVE_CHOICES:?}"
                    ));
                }
            }
            Ok(())
        }
        _ => serde_json::from_value::<EmptySettings>(value.clone())
            .map(|_| ())
            .map_err(|error| error.to_string()),
    }
}

/// Field names accepted for a kind, derived from the struct defaults so the
/// schema and the validator cannot drift apart.
pub fn settings_fields(kind: ChannelKind) -> Vec<String> {
    let value = match kind {
        ChannelKind::Chat => serde_json::to_value(ChatSettings::default()),
        _ => serde_json::to_value(EmptySettings::default()),
    }
    .unwrap_or(Value::Object(Default::default()));
    value
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
pub struct KindInfo {
    pub kind: &'static str,
    pub capabilities: KindCapabilities,
    pub settings: Vec<String>,
}

/// Built-in kinds in a stable order, for `GET /api/channel-kinds`.
pub fn all_kinds() -> Vec<KindInfo> {
    const ORDER: &[ChannelKind] = &[
        ChannelKind::Chat,
        ChannelKind::Dm,
        ChannelKind::GroupDm,
        ChannelKind::Category,
        ChannelKind::Support,
    ];
    ORDER
        .iter()
        .map(|kind| KindInfo {
            kind: kind.as_str(),
            capabilities: capabilities(*kind),
            settings: settings_fields(*kind),
        })
        .collect()
}

/// Archive durations accepted by the API, in minutes.
pub const AUTO_ARCHIVE_CHOICES: &[i64] = &[60, 1440, 4320, 10080];
pub const DEFAULT_AUTO_ARCHIVE_MINUTES: i64 = 1440;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_accepts_messages_and_discussion_threads() {
        let caps = capabilities(ChannelKind::Chat);
        assert_eq!(caps.channel_messages, ChannelMessagePolicy::Allowed);
        assert_eq!(caps.presentation, Presentation::Timeline);
        assert!(allows_public_threads(ChannelKind::Chat));
        assert!(allows_private_threads(ChannelKind::Chat));
    }

    #[test]
    fn direct_messages_have_no_threads() {
        for kind in [ChannelKind::Dm, ChannelKind::GroupDm] {
            assert!(accepts_channel_messages(kind));
            assert!(!allows_threads(kind));
            assert_eq!(capabilities(kind).presentation, Presentation::Timeline);
        }
    }

    #[test]
    fn category_takes_nothing() {
        let caps = capabilities(ChannelKind::Category);
        assert_eq!(caps.channel_messages, ChannelMessagePolicy::Forbidden);
        assert!(caps.threads.is_empty());
        assert_eq!(caps.presentation, Presentation::Grouping);
        assert!(!accepts_channel_messages(ChannelKind::Category));
        assert!(!allows_threads(ChannelKind::Category));
    }

    #[test]
    fn settings_are_validated_per_kind() {
        assert!(validate_settings(
            ChannelKind::Chat,
            &serde_json::json!({"slowmode_secs": 30, "nsfw": false})
        )
        .is_ok());
        // Typos are rejected instead of silently dropped.
        assert!(validate_settings(ChannelKind::Chat, &serde_json::json!({"slow_mode": 30})).is_err());
        // Wrong value types are rejected.
        assert!(validate_settings(ChannelKind::Chat, &serde_json::json!({"slowmode_secs": "30"})).is_err());
        // Semantic bounds.
        assert!(validate_settings(ChannelKind::Chat, &serde_json::json!({"slowmode_secs": 999_999})).is_err());
        assert!(validate_settings(
            ChannelKind::Chat,
            &serde_json::json!({"default_auto_archive_minutes": 120})
        )
        .is_err());
        // Non-chat kinds take no settings at all.
        assert!(validate_settings(ChannelKind::Dm, &serde_json::json!({"x": 1})).is_err());
        assert!(validate_settings(ChannelKind::Dm, &serde_json::json!({})).is_ok());
        // Settings must be an object.
        assert!(validate_settings(ChannelKind::Chat, &serde_json::json!([])).is_err());
    }

    #[test]
    fn settings_fields_come_from_the_struct() {
        let fields = settings_fields(ChannelKind::Chat);
        assert!(fields.contains(&"slowmode_secs".to_string()));
        assert!(fields.contains(&"nsfw".to_string()));
        assert!(settings_fields(ChannelKind::Category).is_empty());
    }

    #[test]
    fn all_kinds_is_stable() {
        let kinds: Vec<&str> = all_kinds().iter().map(|info| info.kind).collect();
        assert_eq!(kinds, vec!["chat", "dm", "group_dm", "category", "support"]);
    }

    #[test]
    fn support_is_an_inbox_of_tickets() {
        let caps = capabilities(ChannelKind::Support);
        assert_eq!(caps.channel_messages, ChannelMessagePolicy::ThreadsOnly);
        assert_eq!(caps.threads, POSTS);
        assert_eq!(caps.presentation, Presentation::ThreadList);
        assert!(!accepts_channel_messages(ChannelKind::Support));
        assert!(allows_public_threads(ChannelKind::Support));
        assert!(!allows_private_threads(ChannelKind::Support));
    }

    #[test]
    fn capabilities_serialize_as_snake_case() {
        let value = serde_json::to_value(capabilities(ChannelKind::Chat)).unwrap();
        assert_eq!(value["channel_messages"], "allowed");
        assert_eq!(value["threads"], serde_json::json!(["public", "private"]));
        assert_eq!(value["presentation"], "timeline");
    }
}
