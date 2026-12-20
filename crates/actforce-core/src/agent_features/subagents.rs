//! Subagent profiles stored under `<ACTFORCE_DATA_ROOT>/agent/agents/settings.json`.
//!
//! Ported/adapted from Pi Star's `subagents.rs` (Apache-2.0) to ActForce's JSON
//! settings layout instead of per-profile markdown frontmatter. Defines the
//! built-in `general`, `explore` and `plan` profiles plus custom CRUD,
//! validation and tool-resolution rules (allow/disallow/read-only).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::WRITE_CAPABLE_TOOLS;

pub const DEFAULT_TOOLS: [&str; 7] = ["read", "bash", "edit", "write", "grep", "find", "ls"];
pub const READ_ONLY_TOOLS: [&str; 4] = ["read", "grep", "find", "ls"];
pub const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
pub const DEFAULT_MAX_CONCURRENT: usize = 10;
pub const MAX_MAX_CONCURRENT: usize = 32;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SubagentProfile {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default, alias = "system_prompt")]
    pub system_prompt: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default, alias = "disallowed_tools")]
    pub disallowed_tools: Vec<String>,
    #[serde(default, alias = "read_only")]
    pub read_only: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub thinking: Option<String>,
    #[serde(default)]
    pub max_turns: Option<u32>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl SubagentProfile {
    pub fn new(name: impl Into<String>, description: impl Into<String>, system_prompt: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            display_name: None,
            description: description.into(),
            system_prompt: system_prompt.into(),
            tools: Vec::new(),
            disallowed_tools: Vec::new(),
            read_only: false,
            model: None,
            thinking: None,
            max_turns: None,
            enabled: true,
            scope: None,
        }
    }

    pub fn display_name(&self) -> &str {
        self.display_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(&self.name)
    }

    fn base_tools(&self) -> Vec<String> {
        let mut names: Vec<String> = if self.tools.is_empty() {
            if self.read_only {
                READ_ONLY_TOOLS.iter().map(|tool| tool.to_string()).collect()
            } else {
                DEFAULT_TOOLS.iter().map(|tool| tool.to_string()).collect()
            }
        } else if self
            .tools
            .iter()
            .any(|tool| tool.eq_ignore_ascii_case("none"))
        {
            Vec::new()
        } else if self
            .tools
            .iter()
            .any(|tool| tool.eq_ignore_ascii_case("all") || tool == "*")
        {
            let mut all: Vec<String> = DEFAULT_TOOLS.iter().map(|tool| tool.to_string()).collect();
            all.push("codemode".to_string());
            all
        } else {
            dedupe_tools(&self.tools)
        };
        let disallow_all = self
            .disallowed_tools
            .iter()
            .any(|tool| tool.eq_ignore_ascii_case("all") || tool == "*");
        if disallow_all {
            names.clear();
        } else {
            let denied: HashSet<String> = self
                .disallowed_tools
                .iter()
                .map(|tool| tool.trim().to_ascii_lowercase())
                .filter(|tool| !tool.is_empty())
                .collect();
            names.retain(|tool| !denied.contains(&tool.to_ascii_lowercase()));
        }
        names
    }

    /// Effective tool allow-list after disallow/read-only rules.
    pub fn resolved_tools(&self) -> Vec<String> {
        let mut names = self.base_tools();
        if self.read_only {
            names.retain(|tool| READ_ONLY_TOOLS.contains(&tool.as_str()));
        }
        names
    }
}

fn dedupe_tools(tools: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    tools
        .iter()
        .map(|tool| tool.trim())
        .filter(|tool| !tool.is_empty())
        .filter(|tool| seen.insert(tool.to_ascii_lowercase()))
        .map(str::to_owned)
        .collect()
}

pub fn builtin_profiles() -> Vec<SubagentProfile> {
    vec![
        SubagentProfile {
            name: "general".into(),
            display_name: Some("General".into()),
            description: "Handle a focused implementation or investigation task".into(),
            system_prompt: "Work autonomously on the delegated task. Keep the final answer concise and include important files, decisions, and remaining risks.".into(),
            tools: DEFAULT_TOOLS.iter().map(|tool| tool.to_string()).collect(),
            disallowed_tools: Vec::new(),
            read_only: false,
            model: None,
            thinking: None,
            max_turns: None,
            enabled: true,
            scope: Some("builtin".into()),
        },
        SubagentProfile {
            name: "explore".into(),
            display_name: Some("Explore".into()),
            description: "Quickly inspect a codebase without modifying it".into(),
            system_prompt: "Explore the codebase to answer the delegated question. Do not modify files. Report concrete findings with file paths and relevant symbols.".into(),
            tools: READ_ONLY_TOOLS.iter().map(|tool| tool.to_string()).collect(),
            disallowed_tools: Vec::new(),
            read_only: true,
            model: None,
            thinking: None,
            max_turns: None,
            enabled: true,
            scope: Some("builtin".into()),
        },
        SubagentProfile {
            name: "plan".into(),
            display_name: Some("Plan".into()),
            description: "Design an implementation plan without modifying files".into(),
            system_prompt: "Produce an implementation-ready plan for the delegated task. Inspect the repository as needed, do not modify files, and call out dependencies, risks, and verification steps.".into(),
            tools: READ_ONLY_TOOLS.iter().map(|tool| tool.to_string()).collect(),
            disallowed_tools: Vec::new(),
            read_only: true,
            model: None,
            thinking: None,
            max_turns: None,
            enabled: true,
            scope: Some("builtin".into()),
        },
    ]
}

pub fn valid_profile_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

pub fn validate_profile(profile: &SubagentProfile) -> Result<()> {
    let name = profile.name.trim();
    if name.is_empty() {
        return Err(anyhow!("profile.name is required"));
    }
    if !valid_profile_name(name) {
        return Err(anyhow!(
            "Agent name may contain only letters, numbers, dots, underscores, and hyphens"
        ));
    }
    if let Some(thinking) = profile
        .thinking
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !THINKING_LEVELS.contains(&thinking) {
            return Err(anyhow!("Invalid thinking level: {thinking}"));
        }
    }
    if let Some(model) = profile
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| value.is_empty())
    {
        let _ = model;
        return Err(anyhow!("profile.model must not be blank"));
    }
    if profile.max_turns == Some(0) {
        return Err(anyhow!("maxTurns must be greater than zero"));
    }
    if profile.read_only {
        let base = profile.base_tools();
        if let Some(tool) = base
            .iter()
            .find(|tool| WRITE_CAPABLE_TOOLS.contains(&tool.as_str()))
        {
            return Err(anyhow!(
                "readOnly profile cannot grant write-capable tool: {tool}"
            ));
        }
    }
    Ok(())
}

pub fn settings_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join("agents").join("settings.json")
}

/// Resolve the profile settings path under an ActForce data root.
pub fn settings_path_for_data_root(data_root: &Path) -> PathBuf {
    quickpi::AgentPaths::resolve(data_root)
        .agent_dir
        .join("agents")
        .join("settings.json")
}

fn default_agent_dir() -> PathBuf {
    crate::config::CONFIG.agent_paths.agent_dir.clone()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    profiles: BTreeMap<String, SubagentProfile>,
    #[serde(default, rename = "disabledBuiltIns")]
    disabled_builtins: Vec<String>,
    #[serde(default, rename = "builtInEnabled")]
    builtin_enabled: Option<bool>,
    #[serde(default, rename = "maxConcurrent")]
    max_concurrent: Option<u32>,
}

impl Default for SettingsFile {
    fn default() -> Self {
        Self {
            version: 1,
            profiles: BTreeMap::new(),
            disabled_builtins: Vec::new(),
            builtin_enabled: None,
            max_concurrent: None,
        }
    }
}

fn read_settings(agent_dir: &Path) -> SettingsFile {
    let path = settings_path(agent_dir);
    let Ok(text) = std::fs::read_to_string(path) else {
        return SettingsFile::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return SettingsFile::default();
    };
    // Be tolerant of hand-edited files: parse known top-level fields
    // independently so one bad profile does not discard the rest.
    let mut settings = SettingsFile::default();
    let Some(object) = value.as_object() else {
        return settings;
    };
    settings.version = object
        .get("version")
        .and_then(Value::as_u64)
        .map(|value| value as u32)
        .unwrap_or(1);
    settings.builtin_enabled = object.get("builtInEnabled").and_then(Value::as_bool);
    settings.max_concurrent = object
        .get("maxConcurrent")
        .and_then(Value::as_u64)
        .map(|value| value as u32);
    if let Some(disabled) = object.get("disabledBuiltIns").and_then(Value::as_array) {
        settings.disabled_builtins = disabled
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
    }
    if let Some(profiles) = object.get("profiles").and_then(Value::as_object) {
        for (key, value) in profiles {
            if let Ok(profile) = serde_json::from_value::<SubagentProfile>(value.clone()) {
                let mut profile = profile;
                if profile.name.trim().is_empty() {
                    profile.name = key.clone();
                }
                settings.profiles.insert(profile.name.clone(), profile);
            }
        }
    }
    settings
}

fn write_settings(agent_dir: &Path, settings: &SettingsFile) -> Result<()> {
    let path = settings_path(agent_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(settings)?;
    let temp = path.with_file_name(format!(
        ".{}-{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("settings"),
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, &path)?;
    Ok(())
}

fn builtin_disabled(settings: &SettingsFile, name: &str) -> bool {
    if settings.builtin_enabled == Some(false) {
        return true;
    }
    settings
        .disabled_builtins
        .iter()
        .any(|entry| entry.eq_ignore_ascii_case(name))
}

/// Builtin + custom profiles, with enable switches applied.
pub fn list_profiles(agent_dir: &Path) -> Vec<SubagentProfile> {
    let settings = read_settings(agent_dir);
    let mut profiles: Vec<SubagentProfile> = builtin_profiles()
        .into_iter()
        .map(|mut profile| {
            if builtin_disabled(&settings, &profile.name) {
                profile.enabled = false;
            }
            profile
        })
        .collect();
    for (name, mut profile) in settings.profiles {
        if profiles
            .iter()
            .any(|builtin| builtin.name.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        profile.scope = Some("custom".into());
        profiles.push(profile);
    }
    let builtin_rank = |name: &str| match name {
        "general" => 0,
        "explore" => 1,
        "plan" => 2,
        _ => 3,
    };
    profiles.sort_by(|a, b| {
        builtin_rank(&a.name)
            .cmp(&builtin_rank(&b.name))
            .then_with(|| a.name.cmp(&b.name))
    });
    profiles
}

pub fn list_active_profiles(agent_dir: &Path) -> Vec<SubagentProfile> {
    list_profiles(agent_dir)
        .into_iter()
        .filter(|profile| profile.enabled)
        .collect()
}

pub fn list_profiles_default() -> Vec<SubagentProfile> {
    list_profiles(&default_agent_dir())
}

pub fn get_profile(agent_dir: &Path, name: &str) -> Option<SubagentProfile> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    list_profiles(agent_dir)
        .into_iter()
        .find(|profile| profile.name.eq_ignore_ascii_case(name))
}

/// Save a custom profile after validation. Built-in names are reserved.
pub fn save_profile(agent_dir: &Path, mut profile: SubagentProfile) -> Result<SubagentProfile> {
    profile.name = profile.name.trim().to_string();
    validate_profile(&profile)?;
    let mut settings = read_settings(agent_dir);
    if builtin_profiles()
        .iter()
        .any(|builtin| builtin.name.eq_ignore_ascii_case(&profile.name))
    {
        return Err(anyhow!("Built-in profiles cannot be overwritten: {}", profile.name));
    }
    profile.name = profile.name.trim().to_string();
    profile.scope = Some("custom".into());
    settings.profiles.insert(profile.name.clone(), profile.clone());
    settings.version = 1;
    write_settings(agent_dir, &settings)?;
    Ok(profile)
}

/// Delete a custom profile. Built-in profiles can only be disabled.
pub fn delete_profile(agent_dir: &Path, name: &str) -> Result<bool> {
    let name = name.trim();
    if name.is_empty() {
        return Err(anyhow!("name is required"));
    }
    if builtin_profiles()
        .iter()
        .any(|builtin| builtin.name.eq_ignore_ascii_case(name))
    {
        return Err(anyhow!("Built-in profiles cannot be deleted: {name}"));
    }
    let mut settings = read_settings(agent_dir);
    let key = settings
        .profiles
        .keys()
        .find(|key| key.eq_ignore_ascii_case(name))
        .cloned();
    let removed = match key {
        Some(key) => settings.profiles.remove(&key).is_some(),
        None => false,
    };
    if removed {
        write_settings(agent_dir, &settings)?;
    }
    Ok(removed)
}

pub fn set_profile_enabled(agent_dir: &Path, name: &str, enabled: bool) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(anyhow!("name is required"));
    }
    let mut settings = read_settings(agent_dir);
    if let Some(builtin) = builtin_profiles()
        .iter()
        .find(|builtin| builtin.name.eq_ignore_ascii_case(name))
    {
        settings
            .disabled_builtins
            .retain(|entry| !entry.eq_ignore_ascii_case(&builtin.name));
        if !enabled {
            settings.disabled_builtins.push(builtin.name.clone());
        }
        write_settings(agent_dir, &settings)?;
        return Ok(());
    }
    let key = settings
        .profiles
        .keys()
        .find(|key| key.eq_ignore_ascii_case(name))
        .cloned()
        .ok_or_else(|| anyhow!("Agent profile not found: {name}"))?;
    if let Some(profile) = settings.profiles.get_mut(&key) {
        profile.enabled = enabled;
    }
    write_settings(agent_dir, &settings)?;
    Ok(())
}

pub fn set_max_concurrent(agent_dir: &Path, value: u32) -> Result<()> {
    if !(1..=MAX_MAX_CONCURRENT as u32).contains(&value) {
        return Err(anyhow!(
            "maxConcurrent must be an integer between 1 and {MAX_MAX_CONCURRENT}"
        ));
    }
    let mut settings = read_settings(agent_dir);
    settings.max_concurrent = Some(value);
    write_settings(agent_dir, &settings)?;
    Ok(())
}

pub fn max_concurrent(agent_dir: &Path) -> usize {
    read_settings(agent_dir)
        .max_concurrent
        .map(|value| value as usize)
        .filter(|value| (1..=MAX_MAX_CONCURRENT).contains(value))
        .unwrap_or(DEFAULT_MAX_CONCURRENT)
}

pub fn builtins_enabled(agent_dir: &Path) -> bool {
    read_settings(agent_dir).builtin_enabled != Some(false)
}

pub fn set_builtin_enabled(agent_dir: &Path, enabled: bool) -> Result<()> {
    let mut settings = read_settings(agent_dir);
    settings.builtin_enabled = Some(enabled);
    write_settings(agent_dir, &settings)?;
    Ok(())
}

/// Serialize a profile to the JSON shape used by API responses.
pub fn profile_json(profile: &SubagentProfile) -> Value {
    let mut value = serde_json::to_value(profile).unwrap_or_else(|_| json!({}));
    if let Some(object) = value.as_object_mut() {
        object.insert("resolvedTools".into(), json!(profile.resolved_tools()));
        object.insert("displayName".into(), json!(profile.display_name()));
        object.insert("scope".into(), json!(profile.scope.clone().unwrap_or_else(|| "custom".into())));
    }
    let _ = Map::new();
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_agent_dir() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let agent_dir = temp.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        (temp, agent_dir)
    }

    #[test]
    fn builtins_list_general_explore_plan() {
        let (_temp, agent_dir) = temp_agent_dir();
        let profiles = list_profiles(&agent_dir);
        let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["general", "explore", "plan"]);
        let explore = get_profile(&agent_dir, "explore").unwrap();
        assert!(explore.read_only);
        assert_eq!(explore.resolved_tools(), READ_ONLY_TOOLS.to_vec());
        let general = get_profile(&agent_dir, "general").unwrap();
        assert_eq!(general.resolved_tools(), DEFAULT_TOOLS.to_vec());
        assert!(settings_path(&agent_dir).ends_with("agents/settings.json"));
    }

    #[test]
    fn custom_profile_crud_and_validation() {
        let (_temp, agent_dir) = temp_agent_dir();
        let mut profile = SubagentProfile::new("review", "Reviews code", "Review the code");
        profile.tools = vec!["read".into(), "grep".into(), "bash".into()];
        profile.disallowed_tools = vec!["bash".into()];
        profile.thinking = Some("high".into());
        profile.model = Some("provider/model".into());
        profile.max_turns = Some(5);
        let saved = save_profile(&agent_dir, profile.clone()).unwrap();
        assert_eq!(saved.scope.as_deref(), Some("custom"));
        let loaded = get_profile(&agent_dir, "review").unwrap();
        assert_eq!(loaded.resolved_tools(), vec!["read", "grep"]);
        assert_eq!(loaded.thinking.as_deref(), Some("high"));
        assert_eq!(loaded.model.as_deref(), Some("provider/model"));
        assert_eq!(loaded.max_turns, Some(5));

        // Allow-list validation failures.
        let mut bad = profile.clone();
        bad.name = "bad name".into();
        assert!(validate_profile(&bad).is_err());
        let mut bad = profile.clone();
        bad.thinking = Some("ultra".into());
        assert!(validate_profile(&bad).is_err());
        let mut bad = profile.clone();
        bad.name = "readonly-writer".into();
        bad.disallowed_tools.clear();
        bad.read_only = true;
        assert!(validate_profile(&bad).is_err());
        let mut bad = profile.clone();
        bad.name = "explore".into();
        assert!(save_profile(&agent_dir, bad).is_err());

        set_profile_enabled(&agent_dir, "review", false).unwrap();
        assert!(!get_profile(&agent_dir, "review").unwrap().enabled);
        assert_eq!(list_active_profiles(&agent_dir).len(), 3);
        set_profile_enabled(&agent_dir, "review", true).unwrap();
        assert!(delete_profile(&agent_dir, "review").unwrap());
        assert!(get_profile(&agent_dir, "review").is_none());
        assert!(delete_profile(&agent_dir, "review").unwrap() == false);
    }

    #[test]
    fn builtin_toggles_and_concurrency_are_persisted() {
        let (_temp, agent_dir) = temp_agent_dir();
        set_profile_enabled(&agent_dir, "explore", false).unwrap();
        assert!(!get_profile(&agent_dir, "explore").unwrap().enabled);
        assert!(set_profile_enabled(&agent_dir, "explore", true).is_ok());
        assert!(get_profile(&agent_dir, "explore").unwrap().enabled);
        assert!(set_max_concurrent(&agent_dir, 4).is_ok());
        assert_eq!(max_concurrent(&agent_dir), 4);
        assert!(set_max_concurrent(&agent_dir, 0).is_err());
        assert!(set_max_concurrent(&agent_dir, 99).is_err());
        set_builtin_enabled(&agent_dir, false).unwrap();
        assert!(!builtins_enabled(&agent_dir));
        assert!(list_active_profiles(&agent_dir).is_empty());
    }

    #[test]
    fn profiles_json_exposes_resolved_tools() {
        let profile = get_profile(&temp_agent_dir().1, "plan").unwrap();
        let value = profile_json(&profile);
        assert_eq!(value["name"], "plan");
        assert_eq!(value["resolvedTools"], json!(["read", "grep", "find", "ls"]));
    }
}
