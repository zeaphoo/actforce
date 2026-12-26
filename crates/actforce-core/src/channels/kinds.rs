//! Channel-kind capabilities and per-kind settings.
//!
//! Kinds are validated in Rust (the database deliberately has no CHECK), so this
//! module is the single source of truth for what a kind accepts and how it is
//! presented. `GET /api/channel-kinds` exposes the same data so clients never
//! branch on `kind` themselves.
//!
//! A channel has three independent configuration sections, each stored in its
//! own column and patched through its own endpoint:
//!
//! * `settings`   (`channels.settings`)   — core behaviour, validated by kind
//! * `agent`      (`channels.agent`)      — agent working principles (prompt/tools)
//! * `appearance` (`channels.appearance`) — user-visible copy (greeting/locale)
//!
//! Not every kind supports every section; [`capabilities`] lists the sections a
//! kind accepts.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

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
    Workbench,
}

/// Which configuration sections a kind accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingSection {
    Settings,
    Agent,
    Appearance,
}

const NO_SECTIONS: &[SettingSection] = &[];
const SETTINGS_ONLY: &[SettingSection] = &[SettingSection::Settings];
const SUPPORT_SECTIONS: &[SettingSection] = &[
    SettingSection::Settings,
    SettingSection::Agent,
    SettingSection::Appearance,
];
const WORK_SECTIONS: &[SettingSection] = &[SettingSection::Settings, SettingSection::Agent];

#[derive(Debug, Clone, Copy, Serialize)]
pub struct KindCapabilities {
    pub channel_messages: ChannelMessagePolicy,
    /// Empty means the kind does not support threads at all.
    pub threads: &'static [ThreadPolicy],
    pub presentation: Presentation,
    /// Configuration sections this kind accepts.
    pub sections: &'static [SettingSection],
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
            sections: SETTINGS_ONLY,
        },
        ChannelKind::Dm | ChannelKind::GroupDm => KindCapabilities {
            channel_messages: ChannelMessagePolicy::Allowed,
            threads: NO_THREADS,
            presentation: Presentation::Timeline,
            sections: NO_SECTIONS,
        },
        ChannelKind::Category => KindCapabilities {
            channel_messages: ChannelMessagePolicy::Forbidden,
            threads: NO_THREADS,
            presentation: Presentation::Grouping,
            sections: NO_SECTIONS,
        },
        ChannelKind::Support => KindCapabilities {
            channel_messages: ChannelMessagePolicy::ThreadsOnly,
            threads: POSTS,
            presentation: Presentation::ThreadList,
            sections: SUPPORT_SECTIONS,
        },
        ChannelKind::Work => KindCapabilities {
            channel_messages: ChannelMessagePolicy::Allowed,
            // Execution records are system-created public threads; interactive
            // messages stay on the main timeline.
            threads: &[ThreadPolicy::Public],
            presentation: Presentation::Workbench,
            sections: WORK_SECTIONS,
        },
    }
}

fn supports_section(kind: ChannelKind, section: SettingSection) -> bool {
    capabilities(kind).sections.contains(&section)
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
// Section 1: core settings (`channels.settings`)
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

/// Silent window after which a new message from the same contact starts a new
/// ticket instead of reusing the open one: 42 days.
pub const DEFAULT_THREAD_SILENCE_MINUTES: i64 = 42 * 24 * 60; // 60480

/// Core settings for `support` channels: ticket behaviour only. Agent working
/// principles live in `agent`, copy lives in `appearance`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportSettings {
    pub thread_silence_minutes: Option<i64>,
}

pub const MIN_WORK_THINKING_INTERVAL_SECS: i64 = 5;
pub const MAX_WORK_THINKING_INTERVAL_SECS: i64 = 86_400;
pub const DEFAULT_WORK_THINKING_INTERVAL_SECS: i64 = 300;

/// Core settings for `work` channels: only the proactive thinking cadence.
/// Goals, rules, plan and lifecycle live in the bound AutonomyAgent state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkSettings {
    pub thinking_interval_secs: Option<i64>,
}

/// Effective thinking interval for a work channel's stored settings, falling
/// back to the explicit default when unset (or unreadable legacy data).
pub fn effective_work_thinking_interval_secs(settings: &Value) -> i64 {
    serde_json::from_value::<WorkSettings>(settings.clone())
        .ok()
        .and_then(|settings| settings.thinking_interval_secs)
        .unwrap_or(DEFAULT_WORK_THINKING_INTERVAL_SECS)
}

// ---------------------------------------------------------------------------
// Section 2: agent (`channels.agent`)
// ---------------------------------------------------------------------------

pub const MAX_AGENT_PROMPT_CHARS: usize = 8_000;
pub const MAX_AGENT_TOOLS: usize = 16;
pub const MAX_AGENT_TOOL_CHARS: usize = 64;
pub const MAX_AGENT_TURNS: u32 = 20;

/// How the channel's agent answers. `tools` are tool ids resolved by the agent
/// runtime when it lands (`add-support-agent-reply`); shape is validated here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSettings {
    pub enabled: Option<bool>,
    /// Working principles (system prompt) for the agent.
    pub system_prompt: Option<String>,
    pub tools: Option<Vec<String>>,
    /// Model override; `None` uses the workspace default.
    pub model: Option<String>,
    pub max_turns: Option<u32>,
}

// ---------------------------------------------------------------------------
// Section 3: appearance (`channels.appearance`)
// ---------------------------------------------------------------------------

pub const MAX_APPEARANCE_TEXT_CHARS: usize = 1_000;

/// User-visible copy for the channel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppearanceSettings {
    pub greeting: Option<String>,
    pub offline_message: Option<String>,
    pub locale: Option<String>,
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

fn section_not_supported(section: SettingSection, kind: ChannelKind) -> String {
    format!(
        "{} settings are not supported for {} channels",
        serde_json::to_value(section)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        kind.as_str()
    )
}

/// Validate `channels.settings` for a kind.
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
        ChannelKind::Support => {
            let parsed: SupportSettings =
                serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
            if let Some(minutes) = parsed.thread_silence_minutes {
                if !(0..=525_600).contains(&minutes) {
                    return Err("thread_silence_minutes must be between 0 and 525600".to_string());
                }
            }
            Ok(())
        }
        ChannelKind::Work => {
            let parsed: WorkSettings =
                serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
            if let Some(secs) = parsed.thinking_interval_secs {
                if !(MIN_WORK_THINKING_INTERVAL_SECS..=MAX_WORK_THINKING_INTERVAL_SECS)
                    .contains(&secs)
                {
                    return Err(format!(
                        "thinking_interval_secs must be between {MIN_WORK_THINKING_INTERVAL_SECS} and {MAX_WORK_THINKING_INTERVAL_SECS}"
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

/// Validate `channels.agent` for a kind.
pub fn validate_agent(kind: ChannelKind, value: &Value) -> Result<(), String> {
    if !supports_section(kind, SettingSection::Agent) {
        return Err(section_not_supported(SettingSection::Agent, kind));
    }
    if !value.is_object() {
        return Err("agent settings must be a JSON object".to_string());
    }
    let parsed: AgentSettings =
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    if let Some(prompt) = parsed.system_prompt.as_deref() {
        if prompt.chars().count() > MAX_AGENT_PROMPT_CHARS {
            return Err(format!(
                "system_prompt must be <= {MAX_AGENT_PROMPT_CHARS} characters"
            ));
        }
    }
    if let Some(tools) = parsed.tools.as_ref() {
        if tools.len() > MAX_AGENT_TOOLS {
            return Err(format!("tools must contain at most {MAX_AGENT_TOOLS} entries"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for tool in tools {
            let trimmed = tool.trim();
            if trimmed.is_empty() || trimmed.chars().count() > MAX_AGENT_TOOL_CHARS {
                return Err(format!(
                    "each tool must be 1..={MAX_AGENT_TOOL_CHARS} characters"
                ));
            }
            if !seen.insert(trimmed.to_string()) {
                return Err(format!("duplicate tool: {trimmed}"));
            }
        }
    }
    if let Some(model) = parsed.model.as_deref() {
        if model.trim().is_empty() || model.chars().count() > 128 {
            return Err("model must be 1..=128 characters".to_string());
        }
    }
    if let Some(turns) = parsed.max_turns {
        if !(1..=MAX_AGENT_TURNS).contains(&turns) {
            return Err(format!("max_turns must be between 1 and {MAX_AGENT_TURNS}"));
        }
    }
    Ok(())
}

/// Validate `channels.appearance` for a kind.
pub fn validate_appearance(kind: ChannelKind, value: &Value) -> Result<(), String> {
    if !supports_section(kind, SettingSection::Appearance) {
        return Err(section_not_supported(SettingSection::Appearance, kind));
    }
    if !value.is_object() {
        return Err("appearance settings must be a JSON object".to_string());
    }
    let parsed: AppearanceSettings =
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    for (field, text) in [
        ("greeting", parsed.greeting.as_deref()),
        ("offline_message", parsed.offline_message.as_deref()),
    ] {
        if let Some(text) = text {
            if text.chars().count() > MAX_APPEARANCE_TEXT_CHARS {
                return Err(format!(
                    "{field} must be <= {MAX_APPEARANCE_TEXT_CHARS} characters"
                ));
            }
        }
    }
    if let Some(locale) = parsed.locale.as_deref() {
        let valid = !locale.is_empty()
            && locale.len() <= 16
            && locale
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
        if !valid {
            return Err("locale must look like zh-CN or en".to_string());
        }
    }
    Ok(())
}

/// Apply a field-level merge patch to a section: object keys overwrite,
/// `null` removes the key (falling back to the default), nested objects merge.
pub fn merge_patch(base: &Value, patch: &Value) -> Result<Value, String> {
    let Some(patch_object) = patch.as_object() else {
        return Err("patch must be a JSON object".to_string());
    };
    let mut merged = base.as_object().cloned().unwrap_or_default();
    merge_object(&mut merged, patch_object);
    Ok(Value::Object(merged))
}

fn merge_object(target: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (key, value) in patch {
        if value.is_null() {
            target.remove(key);
            continue;
        }
        match (target.get_mut(key), value.as_object()) {
            (Some(Value::Object(existing)), Some(patch_object)) => {
                merge_object(existing, patch_object);
            }
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Introspection
// ---------------------------------------------------------------------------

fn fields_of<T: Serialize + Default>() -> Vec<String> {
    let value = serde_json::to_value(T::default()).unwrap_or(Value::Object(Default::default()));
    value
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default()
}

/// Core settings field names accepted for a kind.
pub fn settings_fields(kind: ChannelKind) -> Vec<String> {
    match kind {
        ChannelKind::Chat => fields_of::<ChatSettings>(),
        ChannelKind::Support => fields_of::<SupportSettings>(),
        ChannelKind::Work => fields_of::<WorkSettings>(),
        _ => fields_of::<EmptySettings>(),
    }
}

/// Agent field names, empty when the kind does not support the section.
pub fn agent_fields(kind: ChannelKind) -> Vec<String> {
    if supports_section(kind, SettingSection::Agent) {
        fields_of::<AgentSettings>()
    } else {
        Vec::new()
    }
}

/// Appearance field names, empty when the kind does not support the section.
pub fn appearance_fields(kind: ChannelKind) -> Vec<String> {
    if supports_section(kind, SettingSection::Appearance) {
        fields_of::<AppearanceSettings>()
    } else {
        Vec::new()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct KindInfo {
    pub kind: &'static str,
    pub capabilities: KindCapabilities,
    pub settings: Vec<String>,
    pub agent: Vec<String>,
    pub appearance: Vec<String>,
}

/// Built-in kinds in a stable order, for `GET /api/channel-kinds`.
pub fn all_kinds() -> Vec<KindInfo> {
    const ORDER: &[ChannelKind] = &[
        ChannelKind::Chat,
        ChannelKind::Dm,
        ChannelKind::GroupDm,
        ChannelKind::Category,
        ChannelKind::Support,
        ChannelKind::Work,
    ];
    ORDER
        .iter()
        .map(|kind| KindInfo {
            kind: kind.as_str(),
            capabilities: capabilities(*kind),
            settings: settings_fields(*kind),
            agent: agent_fields(*kind),
            appearance: appearance_fields(*kind),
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
        assert_eq!(caps.sections, SETTINGS_ONLY);
        assert!(allows_public_threads(ChannelKind::Chat));
        assert!(allows_private_threads(ChannelKind::Chat));
    }

    #[test]
    fn direct_messages_have_no_threads() {
        for kind in [ChannelKind::Dm, ChannelKind::GroupDm] {
            assert!(accepts_channel_messages(kind));
            assert!(!allows_threads(kind));
            assert_eq!(capabilities(kind).presentation, Presentation::Timeline);
            assert!(capabilities(kind).sections.is_empty());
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
        assert_eq!(
            kinds,
            vec!["chat", "dm", "group_dm", "category", "support", "work"]
        );
    }

    #[test]
    fn support_is_an_inbox_of_tickets() {
        let caps = capabilities(ChannelKind::Support);
        assert_eq!(caps.channel_messages, ChannelMessagePolicy::ThreadsOnly);
        assert_eq!(caps.threads, POSTS);
        assert_eq!(caps.presentation, Presentation::ThreadList);
        assert_eq!(caps.sections, SUPPORT_SECTIONS);
        assert!(!accepts_channel_messages(ChannelKind::Support));
        assert!(allows_public_threads(ChannelKind::Support));
        assert!(!allows_private_threads(ChannelKind::Support));
    }

    #[test]
    fn support_settings_are_validated() {
        assert!(validate_settings(
            ChannelKind::Support,
            &serde_json::json!({ "thread_silence_minutes": 60480 })
        )
        .is_ok());
        assert!(validate_settings(
            ChannelKind::Support,
            &serde_json::json!({ "thread_silence_minutes": 525_601 })
        )
        .is_err());
        // Agent/appearance fields are not core settings.
        assert!(validate_settings(
            ChannelKind::Support,
            &serde_json::json!({ "greeting": "hi" })
        )
        .is_err());
        let fields = settings_fields(ChannelKind::Support);
        assert_eq!(fields, vec!["thread_silence_minutes".to_string()]);
    }

    #[test]
    fn agent_settings_are_validated_and_support_only() {
        assert!(validate_agent(
            ChannelKind::Support,
            &serde_json::json!({
                "enabled": true,
                "system_prompt": "回答要简洁，查不到就转人工",
                "tools": ["history", "faq"],
                "model": "gpt-x",
                "max_turns": 6
            })
        )
        .is_ok());
        assert!(validate_agent(
            ChannelKind::Support,
            &serde_json::json!({ "max_turns": 0 })
        )
        .is_err());
        assert!(validate_agent(
            ChannelKind::Support,
            &serde_json::json!({ "tools": ["a", "a"] })
        )
        .is_err());
        assert!(validate_agent(
            ChannelKind::Support,
            &serde_json::json!({ "unknown_field": 1 })
        )
        .is_err());
        // Chat has no agent section.
        assert!(validate_agent(ChannelKind::Chat, &serde_json::json!({})).is_err());
    }

    #[test]
    fn appearance_settings_are_validated_and_support_only() {
        assert!(validate_appearance(
            ChannelKind::Support,
            &serde_json::json!({
                "greeting": "你好，请问有什么可以帮您？",
                "offline_message": "我们会在工作时间回复",
                "locale": "zh-CN"
            })
        )
        .is_ok());
        assert!(validate_appearance(
            ChannelKind::Support,
            &serde_json::json!({ "locale": "中文" })
        )
        .is_err());
        assert!(validate_appearance(ChannelKind::Chat, &serde_json::json!({})).is_err());
    }

    #[test]
    fn merge_patch_applies_field_level_and_removes_nulls() {
        let base = serde_json::json!({ "enabled": true, "system_prompt": "p", "max_turns": 6 });
        let merged = merge_patch(
            &base,
            &serde_json::json!({ "system_prompt": "q", "max_turns": null }),
        )
        .unwrap();
        assert_eq!(
            merged,
            serde_json::json!({ "enabled": true, "system_prompt": "q" })
        );
        assert!(merge_patch(&base, &serde_json::json!([])).is_err());
    }

    #[test]
    fn work_has_workbench_capabilities_and_no_appearance() {
        let caps = capabilities(ChannelKind::Work);
        assert_eq!(caps.channel_messages, ChannelMessagePolicy::Allowed);
        assert_eq!(caps.threads, &[ThreadPolicy::Public]);
        assert_eq!(caps.presentation, Presentation::Workbench);
        assert_eq!(
            caps.sections,
            &[SettingSection::Settings, SettingSection::Agent]
        );
        assert!(allows_public_threads(ChannelKind::Work));
        assert!(!allows_private_threads(ChannelKind::Work));
        assert!(validate_agent(ChannelKind::Work, &serde_json::json!({})).is_ok());
        assert!(validate_appearance(ChannelKind::Work, &serde_json::json!({})).is_err());
        let info = all_kinds()
            .into_iter()
            .find(|info| info.kind == "work")
            .expect("work kind info");
        let caps = serde_json::to_value(info.capabilities).unwrap();
        assert_eq!(caps["presentation"], "workbench");
        assert_eq!(caps["threads"], serde_json::json!(["public"]));
        assert_eq!(
            caps["sections"],
            serde_json::json!(["settings", "agent"])
        );
    }

    #[test]
    fn work_settings_validate_thinking_interval_strictly() {
        assert!(validate_settings(ChannelKind::Work, &serde_json::json!({})).is_ok());
        assert!(validate_settings(
            ChannelKind::Work,
            &serde_json::json!({ "thinking_interval_secs": 5 })
        )
        .is_ok());
        assert!(validate_settings(
            ChannelKind::Work,
            &serde_json::json!({ "thinking_interval_secs": 86400 })
        )
        .is_ok());
        for invalid in [
            serde_json::json!({ "thinking_interval_secs": 0 }),
            serde_json::json!({ "thinking_interval_secs": -5 }),
            serde_json::json!({ "thinking_interval_secs": 86401 }),
            serde_json::json!({ "thinking_interval_secs": "60" }),
            serde_json::json!({ "thinking_interval_secs": 60.5 }),
            serde_json::json!({ "unknown": 60 }),
        ] {
            assert!(
                validate_settings(ChannelKind::Work, &invalid).is_err(),
                "should reject {invalid}"
            );
        }
        assert_eq!(
            settings_fields(ChannelKind::Work),
            vec!["thinking_interval_secs".to_string()]
        );
    }

    #[test]
    fn capabilities_serialize_as_snake_case() {
        let value = serde_json::to_value(capabilities(ChannelKind::Chat)).unwrap();
        assert_eq!(value["channel_messages"], "allowed");
        assert_eq!(value["threads"], serde_json::json!(["public", "private"]));
        assert_eq!(value["presentation"], "timeline");
        assert_eq!(value["sections"], serde_json::json!(["settings"]));
    }
}
