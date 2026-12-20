//! The `// @options:` line in front of a script, ported from pi's
//! `@earendil-works/quickpi-codemode/source` so a script behaves the same on both
//! engines.

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

const OPTIONS_PREFIX: &str = "// @options:";
const SUPPORTED_FIELDS_TEXT: &str = "`max_output_tokens` and `timeout_ms`";
/// Largest delay `setTimeout` supports, which bounds `timeout_ms`.
const MAX_TIMEOUT_MS: u64 = 2_147_483_647;

#[derive(Debug, Clone, Default)]
pub struct SourceOptions {
    pub max_output_tokens: Option<u64>,
    pub timeout: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct SourceError(String);

impl fmt::Display for SourceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for SourceError {}

/// Split the optional first-line options directive from the script body.
pub fn parse_source(input: &str) -> Result<(String, SourceOptions), SourceError> {
    if input.trim().is_empty() {
        return Err(SourceError(
            "Expected JavaScript source text (non-empty). Provide JS only, optionally with a first line `// @options: {\"max_output_tokens\": 1000}`.".into(),
        ));
    }
    let lines: Vec<&str> = input.split('\n').collect();
    if let Some(index) = lines
        .iter()
        .enumerate()
        .find(|(index, line)| *index > 0 && line.trim_start().starts_with(OPTIONS_PREFIX))
        .map(|(index, _)| index)
    {
        return Err(SourceError(format!(
            "The {OPTIONS_PREFIX} line must be the first line of the input; found one on line {}",
            index + 1
        )));
    }
    let first_line = lines[0].trim_end_matches('\r');
    let trimmed = first_line.trim_start();
    if !trimmed.starts_with(OPTIONS_PREFIX) {
        return Ok((input.to_string(), SourceOptions::default()));
    }
    let code = match input.find('\n') {
        Some(index) => input[index..].to_string(),
        None => String::new(),
    };
    if code.trim().is_empty() {
        return Err(SourceError(
            "The @options line must be followed by JavaScript source on subsequent lines".into(),
        ));
    }
    let options = parse_options(trimmed[OPTIONS_PREFIX.len()..].trim())?;
    Ok((code, options))
}

fn parse_options(directive: &str) -> Result<SourceOptions, SourceError> {
    if directive.is_empty() {
        return Err(SourceError(format!(
            "@options must be a JSON object with supported fields {SUPPORTED_FIELDS_TEXT}"
        )));
    }
    let value: serde_json::Value = serde_json::from_str(directive).map_err(|error| {
        SourceError(format!(
            "@options must be valid JSON with supported fields {SUPPORTED_FIELDS_TEXT}: {error}"
        ))
    })?;
    let Some(object) = value.as_object() else {
        return Err(SourceError(format!(
            "@options must be a JSON object with supported fields {SUPPORTED_FIELDS_TEXT}"
        )));
    };
    let mut allowed = BTreeSet::new();
    allowed.insert("max_output_tokens");
    allowed.insert("timeout_ms");
    for key in object.keys() {
        if !allowed.contains(key.as_str()) {
            return Err(SourceError(format!(
                "@options only supports {SUPPORTED_FIELDS_TEXT}; got `{key}`"
            )));
        }
    }
    let mut options = SourceOptions::default();
    if let Some(value) = object.get("max_output_tokens") {
        let Some(value) = value
            .as_u64()
            .filter(|value| *value <= 9_007_199_254_740_991)
        else {
            return Err(SourceError(
                "@options field `max_output_tokens` must be a non-negative safe integer".into(),
            ));
        };
        options.max_output_tokens = Some(value);
    }
    if let Some(value) = object.get("timeout_ms") {
        let valid = value
            .as_u64()
            .filter(|value| *value > 0 && *value <= MAX_TIMEOUT_MS);
        let Some(value) = valid else {
            return Err(SourceError(format!(
                "@options field `timeout_ms` must be a positive integer up to {MAX_TIMEOUT_MS}"
            )));
        };
        options.timeout = Some(Duration::from_millis(value));
    }
    Ok(options)
}
