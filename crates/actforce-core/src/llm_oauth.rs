//! Native Rust OAuth login subsystem for model providers.
//!
//! Implements the seven first-party OAuth adapters (Anthropic, GitHub Copilot,
//! OpenAI ChatGPT, OpenRouter, xAI, Kimi Code, Meta), the admin flow service
//! backed by the shared `/stream` hub, encrypted credential persistence and
//! single-flight access-token refresh with bounded, redacted HTTP calls.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use futures::StreamExt;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rand::RngCore;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::database::DbPool;
use crate::llm::{
    now_ms, read_provider_oauth_credential, save_provider_oauth_credential,
    update_provider_oauth_status, LlmProviderRow, AUTH_TYPE_NONE,
};
use crate::stream::StreamHub;

pub const OAUTH_FLOW_TTL: Duration = Duration::from_secs(10 * 60);
pub const OAUTH_REFRESH_SKEW_MS: i64 = 5 * 60 * 1000;
const MAX_OAUTH_RESPONSE_BYTES: usize = 256 * 1024;
const DEFAULT_OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(15);

const AUTH_TYPE_API_KEY: &str = "api_key";
const AUTH_TYPE_OAUTH: &str = "oauth";
const OAUTH_STATUS_ERROR: &str = "error";

// ---------------------------------------------------------------------------
// Shared OAuth value types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct OAuthError {
    pub message: String,
}

impl OAuthError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: sanitize_oauth_message(&message.into()),
        }
    }
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OAuthError {}

#[derive(Debug, Clone)]
pub struct OAuthTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in_seconds: Option<i64>,
    pub expires_at_ms: Option<i64>,
    pub account_label: Option<String>,
    pub extra: Map<String, Value>,
}

impl OAuthTokens {
    fn expiry_ms(&self) -> Option<i64> {
        self.expires_at_ms
            .or_else(|| self.expires_in_seconds.map(|seconds| now_ms() + seconds.saturating_mul(1000)))
    }
}

#[derive(Debug, Clone, Default)]
pub struct OAuthAppliedAuth {
    pub headers: BTreeMap<String, String>,
    pub base_url: Option<String>,
    pub params: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct OAuthPromptOption {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone)]
pub enum OAuthStep {
    AuthUrl {
        url: String,
        instructions: String,
        state: Value,
    },
    DeviceCode {
        user_code: String,
        verification_uri: String,
        interval_seconds: u64,
        expires_in_seconds: u64,
        state: Value,
    },
    Prompt {
        message: String,
        placeholder: Option<String>,
        state: Value,
    },
    Select {
        message: String,
        options: Vec<OAuthPromptOption>,
        state: Value,
    },
    Complete {
        tokens: OAuthTokens,
        account_label: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub enum DevicePollOutcome {
    Pending,
    SlowDown { interval_seconds: Option<u64> },
    Complete(OAuthTokens),
    Expired,
}

#[async_trait]
pub trait ProviderOAuthAdapter: Send + Sync {
    fn provider_id(&self) -> &'static str;
    fn oauth_label(&self) -> Option<&'static str> {
        None
    }
    fn api(&self) -> &'static str;

    async fn start(&self) -> Result<OAuthStep, OAuthError>;

    async fn submit(&self, _state: &Value, _input: &str) -> Result<OAuthStep, OAuthError> {
        Err(OAuthError::new("adapter does not accept manual replies"))
    }

    async fn poll_device(&self, _state: &Value) -> Result<DevicePollOutcome, OAuthError> {
        Err(OAuthError::new("adapter does not use a device code flow"))
    }

    async fn refresh(&self, _credential: &Value) -> Result<OAuthTokens, OAuthError> {
        Err(OAuthError::new("adapter does not support token refresh"))
    }

    fn apply_auth(&self, credential: &Value, base_url: &str) -> OAuthAppliedAuth;
}

/// Resolution of the effective provider credential for discovery, test and
/// runtime requests. This intentionally carries enough metadata for the
/// quickpi-ai request layer (header/base-url/param preparation) without
/// logging or serialising it.
#[derive(Clone, Default)]
pub struct AuthResolution {
    pub auth_type: String,
    pub api_key: Option<String>,
    pub access_token: Option<String>,
    pub oauth: bool,
    pub account_label: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub base_url: Option<String>,
    pub params: BTreeMap<String, String>,
    pub auth_version: i64,
    pub oauth_token_hash: Option<String>,
    pub adapter_id: Option<String>,
}


impl std::fmt::Debug for AuthResolution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthResolution")
            .field("auth_type", &self.auth_type)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("access_token", &self.access_token.as_ref().map(|_| "<redacted>"))
            .field("oauth", &self.oauth)
            .field("account_label", &self.account_label)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("base_url", &self.base_url)
            .field("params", &self.params.keys().collect::<Vec<_>>())
            .field("auth_version", &self.auth_version)
            .field("oauth_token_hash", &self.oauth_token_hash)
            .field("adapter_id", &self.adapter_id)
            .finish()
    }
}

impl AuthResolution {
    pub fn request_token(&self) -> Option<&str> {
        self.access_token
            .as_deref()
            .or(self.api_key.as_deref())
    }

    pub fn secrets(&self) -> Vec<String> {
        self.access_token
            .iter()
            .chain(self.api_key.iter())
            .cloned()
            .collect()
    }

    pub fn effective_base_url<'a>(&'a self, fallback: &'a str) -> &'a str {
        self.base_url.as_deref().unwrap_or(fallback)
    }
}

// ---------------------------------------------------------------------------
// Small security/HTTP helpers
// ---------------------------------------------------------------------------

fn random_bytes(len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes
}

fn random_token(len: usize) -> String {
    URL_SAFE_NO_PAD.encode(random_bytes(len))
}

fn generate_pkce() -> (String, String) {
    let verifier = random_token(32);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

fn http_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn map_reqwest_error(error: &reqwest::Error, operation: &str) -> OAuthError {
    if error.is_timeout() {
        OAuthError::new(format!("{operation}: request timed out"))
    } else if error.is_connect() {
        OAuthError::new(format!("{operation}: connection failed"))
    } else {
        OAuthError::new(format!("{operation}: request failed"))
    }
}

fn sanitize_code(raw: &str) -> String {
    raw.chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        .take(64)
        .collect()
}

fn response_error_code(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    for key in ["error", "code"] {
        if let Some(raw) = value.get(key).and_then(Value::as_str) {
            let code = sanitize_code(raw);
            if !code.is_empty() {
                return Some(code);
            }
        }
    }
    if let Some(error) = value.get("error").and_then(Value::as_object) {
        if let Some(raw) = error.get("code").or_else(|| error.get("type")).and_then(Value::as_str) {
            let code = sanitize_code(raw);
            if !code.is_empty() {
                return Some(code);
            }
        }
    }
    None
}

fn status_error(operation: &str, status: reqwest::StatusCode, body: &str) -> OAuthError {
    let code = response_error_code(body);
    let message = match code {
        Some(code) => format!("{operation} failed (HTTP {}: {code})", status.as_u16()),
        None => format!("{operation} failed (HTTP {})", status.as_u16()),
    };
    OAuthError::new(message)
}

fn json_body(operation: &str, body: &str) -> Result<Value, OAuthError> {
    serde_json::from_str::<Value>(body)
        .map_err(|_| OAuthError::new(format!("{operation} returned invalid JSON")))
}

fn required_string(value: &Value, field: &str, operation: &str) -> Result<String, OAuthError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| OAuthError::new(format!("{operation} response is missing {field}")))
}

fn optional_string(value: &Value, field: &str) -> Option<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn positive_number(value: Option<&Value>) -> Option<i64> {
    let number = match value? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }?;
    (number > 0).then_some(number)
}

fn trusted_verification_uri(raw: &str, require_https: bool) -> Option<String> {
    let url = reqwest::Url::parse(raw.trim()).ok()?;
    let scheme = url.scheme();
    if require_https {
        if scheme != "https" {
            return None;
        }
    } else if scheme != "https" && scheme != "http" {
        return None;
    }
    if url.host_str().map(str::is_empty).unwrap_or(true) {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    Some(url.to_string())
}

async fn read_limited_body(response: reqwest::Response, operation: &str) -> Result<String, OAuthError> {
    if let Some(length) = response.content_length() {
        if length > MAX_OAUTH_RESPONSE_BYTES as u64 {
            return Err(OAuthError::new(format!("{operation} response is too large")));
        }
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| map_reqwest_error(&error, operation))?;
        if body.len().saturating_add(chunk.len()) > MAX_OAUTH_RESPONSE_BYTES {
            return Err(OAuthError::new(format!("{operation} response is too large")));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).to_string())
}

async fn execute(
    request: reqwest::RequestBuilder,
    operation: &str,
) -> Result<(reqwest::StatusCode, String), OAuthError> {
    let response = request
        .send()
        .await
        .map_err(|error| map_reqwest_error(&error, operation))?;
    let status = response.status();
    let body = read_limited_body(response, operation).await?;
    Ok((status, body))
}

fn ensure_success(
    operation: &str,
    status: reqwest::StatusCode,
    body: &str,
) -> Result<(), OAuthError> {
    if status.is_success() {
        Ok(())
    } else {
        Err(status_error(operation, status, body))
    }
}

pub fn sanitize_oauth_message(message: &str) -> String {
    let mut sanitized = crate::llm::sanitize_error_message(message, &[]);
    // Strip query strings from any URL-like token in error text; OAuth
    // callbacks can carry codes/states that must never be echoed.
    let mut parts = Vec::new();
    for word in sanitized.split_whitespace() {
        if word.starts_with("http://") || word.starts_with("https://") {
            if let Some((base, _)) = word.split_once('?') {
                parts.push(format!("{base}?***"));
                continue;
            }
        }
        parts.push(word.to_string());
    }
    sanitized = parts.join(" ");
    if sanitized.chars().count() > 300 {
        sanitized = sanitized.chars().take(300).collect::<String>() + "…";
    }
    sanitized
}

fn sanitize_with_secrets(message: &str, secrets: &[String]) -> String {
    let replaced = crate::llm::sanitize_error_message(message, secrets);
    sanitize_oauth_message(&replaced)
}

fn credential_access_token(credential: &Value) -> Option<String> {
    ["access_token", "access", "accessToken"]
        .iter()
        .find_map(|key| credential.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn credential_refresh_token(credential: &Value) -> Option<String> {
    ["refresh_token", "refresh", "refreshToken"]
        .iter()
        .find_map(|key| credential.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn credential_expires_at_ms(credential: &Value) -> Option<i64> {
    ["expires_at", "expiresAt", "expires"]
        .iter()
        .find_map(|key| credential.get(*key).and_then(Value::as_i64))
        .filter(|value| *value > 0)
}

fn build_credential(
    provider_id: &str,
    tokens: &OAuthTokens,
    previous: Option<&Value>,
) -> Value {
    let mut object = previous
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    object.insert("type".into(), json!("oauth"));
    object.insert("access_token".into(), json!(tokens.access_token));
    if let Some(refresh) = tokens
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        object.insert("refresh_token".into(), json!(refresh));
    } else if previous
        .and_then(|value| value.get("refresh_token"))
        .and_then(Value::as_str)
        .is_none()
    {
        object.remove("refresh_token");
    }
    if let Some(expires) = tokens.expiry_ms() {
        object.insert("expires_at".into(), json!(expires));
    }
    object.insert("provider".into(), json!(provider_id));
    for (key, value) in &tokens.extra {
        object.insert(key.clone(), value.clone());
    }
    Value::Object(object)
}

fn generic_bearer_auth(token: &str) -> OAuthAppliedAuth {
    let mut headers = BTreeMap::new();
    headers.insert("Authorization".into(), format!("Bearer {token}"));
    OAuthAppliedAuth {
        headers,
        base_url: None,
        params: BTreeMap::new(),
    }
}

// ---------------------------------------------------------------------------
// Adapters
// ---------------------------------------------------------------------------

const ANTHROPIC_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const ANTHROPIC_AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
const ANTHROPIC_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const ANTHROPIC_COPY_REDIRECT_URI: &str = "https://platform.claude.com/oauth/code/callback";
const ANTHROPIC_SCOPES: &str = "org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload";

pub struct AnthropicAdapter {
    authorize_url: String,
    token_url: String,
    redirect_uri: String,
    client: reqwest::Client,
}

impl AnthropicAdapter {
    pub fn new() -> Self {
        Self::with_endpoints(
            ANTHROPIC_AUTHORIZE_URL,
            ANTHROPIC_TOKEN_URL,
            ANTHROPIC_COPY_REDIRECT_URI,
        )
    }

    pub fn with_endpoints(
        authorize_url: impl Into<String>,
        token_url: impl Into<String>,
        redirect_uri: impl Into<String>,
    ) -> Self {
        Self {
            authorize_url: authorize_url.into(),
            token_url: token_url.into(),
            redirect_uri: redirect_uri.into(),
            client: http_client(DEFAULT_OAUTH_HTTP_TIMEOUT),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.client = http_client(timeout);
        self
    }
}

impl Default for AnthropicAdapter {
    fn default() -> Self {
        Self::new()
    }
}

fn parse_anthropic_input(input: &str) -> (Option<String>, Option<String>) {
    let value = input.trim();
    if value.is_empty() {
        return (None, None);
    }
    if let Ok(url) = reqwest::Url::parse(value) {
        let code = url
            .query_pairs()
            .find(|(key, _)| key == "code")
            .map(|(_, value)| value.into_owned());
        let state = url
            .query_pairs()
            .find(|(key, _)| key == "state")
            .map(|(_, value)| value.into_owned());
        return (code, state);
    }
    if let Some((code, state)) = value.split_once('#') {
        return (
            (!code.trim().is_empty()).then(|| code.trim().to_string()),
            (!state.trim().is_empty()).then(|| state.trim().to_string()),
        );
    }
    if value.contains("code=") {
        if let Ok(url) = reqwest::Url::parse(&format!("http://localhost/?{value}")) {
            let code = url
                .query_pairs()
                .find(|(key, _)| key == "code")
                .map(|(_, value)| value.into_owned());
            let state = url
                .query_pairs()
                .find(|(key, _)| key == "state")
                .map(|(_, value)| value.into_owned());
            return (code, state);
        }
    }
    (Some(value.to_string()), None)
}

#[async_trait]
impl ProviderOAuthAdapter for AnthropicAdapter {
    fn provider_id(&self) -> &'static str {
        "anthropic"
    }

    fn oauth_label(&self) -> Option<&'static str> {
        Some("Claude account")
    }

    fn api(&self) -> &'static str {
        "anthropic-messages"
    }

    async fn start(&self) -> Result<OAuthStep, OAuthError> {
        let (verifier, challenge) = generate_pkce();
        let mut url = reqwest::Url::parse(&self.authorize_url)
            .map_err(|_| OAuthError::new("invalid Anthropic authorization URL"))?;
        url.query_pairs_mut()
            .append_pair("code", "true")
            .append_pair("client_id", ANTHROPIC_CLIENT_ID)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &self.redirect_uri)
            .append_pair("scope", ANTHROPIC_SCOPES)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &verifier);
        Ok(OAuthStep::AuthUrl {
            url: url.to_string(),
            instructions:
                "Complete login in your browser, then paste the authorization code or final redirect URL here."
                    .into(),
            state: json!({
                "verifier": verifier,
                "oauth_state": verifier,
                "redirect_uri": self.redirect_uri,
            }),
        })
    }

    async fn submit(&self, state: &Value, input: &str) -> Result<OAuthStep, OAuthError> {
        let verifier = state
            .get("verifier")
            .and_then(Value::as_str)
            .ok_or_else(|| OAuthError::new("Anthropic flow state is missing"))?;
        let expected_state = state
            .get("oauth_state")
            .and_then(Value::as_str)
            .unwrap_or(verifier);
        let redirect_uri = state
            .get("redirect_uri")
            .and_then(Value::as_str)
            .unwrap_or(self.redirect_uri.as_str());
        let (code, returned_state) = parse_anthropic_input(input);
        let code = code.ok_or_else(|| OAuthError::new("Missing authorization code"))?;
        if let Some(returned_state) = returned_state.as_deref() {
            if returned_state != expected_state {
                return Err(OAuthError::new("OAuth state mismatch"));
            }
        }
        let body = json!({
            "grant_type": "authorization_code",
            "client_id": ANTHROPIC_CLIENT_ID,
            "code": code,
            "state": returned_state.unwrap_or_else(|| expected_state.to_string()),
            "redirect_uri": redirect_uri,
            "code_verifier": verifier,
        });
        let (status, raw) = execute(
            self.client.post(&self.token_url).json(&body),
            "Anthropic token exchange",
        )
        .await?;
        ensure_success("Anthropic token exchange", status, &raw)?;
        let value = json_body("Anthropic token exchange", &raw)?;
        let access_token = required_string(&value, "access_token", "Anthropic token exchange")?;
        let refresh_token = optional_string(&value, "refresh_token");
        let expires_in = positive_number(value.get("expires_in")).unwrap_or(3600);
        Ok(OAuthStep::Complete {
            tokens: OAuthTokens {
                access_token,
                refresh_token,
                expires_in_seconds: Some(expires_in),
                expires_at_ms: None,
                account_label: None,
                extra: Map::new(),
            },
            account_label: None,
        })
    }

    async fn refresh(&self, credential: &Value) -> Result<OAuthTokens, OAuthError> {
        let refresh_token = credential_refresh_token(credential)
            .ok_or_else(|| OAuthError::new("Anthropic credential has no refresh token"))?;
        let body = json!({
            "grant_type": "refresh_token",
            "client_id": ANTHROPIC_CLIENT_ID,
            "refresh_token": refresh_token,
        });
        let (status, raw) = execute(
            self.client.post(&self.token_url).json(&body),
            "Anthropic token refresh",
        )
        .await?;
        ensure_success("Anthropic token refresh", status, &raw)?;
        let value = json_body("Anthropic token refresh", &raw)?;
        let access_token = required_string(&value, "access_token", "Anthropic token refresh")?;
        let refresh_token = optional_string(&value, "refresh_token");
        let expires_in = positive_number(value.get("expires_in")).unwrap_or(3600);
        Ok(OAuthTokens {
            access_token,
            refresh_token,
            expires_in_seconds: Some(expires_in),
            expires_at_ms: None,
            account_label: None,
            extra: Map::new(),
        })
    }

    fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
        let mut headers = BTreeMap::new();
        if let Some(token) = credential_access_token(credential) {
            headers.insert("Authorization".into(), format!("Bearer {token}"));
        }
        headers.insert(
            "anthropic-beta".into(),
            "claude-code-20250219,oauth-2025-04-20".into(),
        );
        headers.insert("user-agent".into(), "claude-cli/2.1.0".into());
        headers.insert("x-app".into(), "cli".into());
        headers.insert("anthropic-dangerous-direct-browser-access".into(), "true".into());
        OAuthAppliedAuth {
            headers,
            base_url: None,
            params: BTreeMap::new(),
        }
    }
}

const COPILOT_CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
const COPILOT_USER_AGENT: &str = "GitHubCopilotChat/0.35.0";
const COPILOT_EDITOR_VERSION: &str = "vscode/1.107.0";
const COPILOT_PLUGIN_VERSION: &str = "copilot-chat/0.35.0";
const COPILOT_INTEGRATION_ID: &str = "vscode-chat";
const COPILOT_API_VERSION: &str = "2026-06-01";

pub struct GitHubCopilotAdapter {
    device_url: String,
    token_url: String,
    copilot_token_url: String,
    enterprise_domain: Option<String>,
    client: reqwest::Client,
}

impl GitHubCopilotAdapter {
    pub fn new() -> Self {
        Self::with_endpoints(
            "https://github.com/login/device/code",
            "https://github.com/login/oauth/access_token",
            "https://api.github.com/copilot_internal/v2/token",
            None,
        )
    }

    pub fn with_endpoints(
        device_url: impl Into<String>,
        token_url: impl Into<String>,
        copilot_token_url: impl Into<String>,
        enterprise_domain: Option<String>,
    ) -> Self {
        Self {
            device_url: device_url.into(),
            token_url: token_url.into(),
            copilot_token_url: copilot_token_url.into(),
            enterprise_domain,
            client: http_client(DEFAULT_OAUTH_HTTP_TIMEOUT),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.client = http_client(timeout);
        self
    }

    async fn exchange_copilot_token(&self, github_token: &str) -> Result<OAuthTokens, OAuthError> {
        let response = self
            .client
            .get(&self.copilot_token_url)
            .header("Accept", "application/json")
            .header("User-Agent", COPILOT_USER_AGENT)
            .header("Editor-Version", COPILOT_EDITOR_VERSION)
            .header("Editor-Plugin-Version", COPILOT_PLUGIN_VERSION)
            .header("Copilot-Integration-Id", COPILOT_INTEGRATION_ID)
            .bearer_auth(github_token);
        let (status, raw) = execute(response, "GitHub Copilot token exchange").await?;
        ensure_success("GitHub Copilot token exchange", status, &raw)?;
        let value = json_body("GitHub Copilot token exchange", &raw)?;
        let token = required_string(&value, "token", "GitHub Copilot token exchange")?;
        let expires_at_secs = positive_number(value.get("expires_at"))
            .ok_or_else(|| OAuthError::new("GitHub Copilot token response is missing expires_at"))?;
        let mut extra = Map::new();
        if let Some(domain) = &self.enterprise_domain {
            extra.insert("enterprise_domain".into(), json!(domain));
        }
        Ok(OAuthTokens {
            access_token: token,
            refresh_token: Some(github_token.to_string()),
            expires_in_seconds: None,
            expires_at_ms: Some(expires_at_secs.saturating_mul(1000)),
            account_label: None,
            extra,
        })
    }
}

impl Default for GitHubCopilotAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ProviderOAuthAdapter for GitHubCopilotAdapter {
    fn provider_id(&self) -> &'static str {
        "github-copilot"
    }

    fn oauth_label(&self) -> Option<&'static str> {
        Some("GitHub Copilot")
    }

    fn api(&self) -> &'static str {
        "openai-responses"
    }

    async fn start(&self) -> Result<OAuthStep, OAuthError> {
        let response = self
            .client
            .post(&self.device_url)
            .header("Accept", "application/json")
            .header("User-Agent", COPILOT_USER_AGENT)
            .form(&[("client_id", COPILOT_CLIENT_ID), ("scope", "read:user")]);
        let (status, raw) = execute(response, "GitHub device authorization").await?;
        ensure_success("GitHub device authorization", status, &raw)?;
        let value = json_body("GitHub device authorization", &raw)?;
        let device_code = required_string(&value, "device_code", "GitHub device authorization")?;
        let user_code = required_string(&value, "user_code", "GitHub device authorization")?;
        let verification_raw =
            required_string(&value, "verification_uri", "GitHub device authorization")?;
        let verification_uri = trusted_verification_uri(&verification_raw, false)
            .ok_or_else(|| OAuthError::new("Untrusted verification_uri in device code response"))?;
        let interval = positive_number(value.get("interval")).unwrap_or(5) as u64;
        let expires_in = positive_number(value.get("expires_in")).unwrap_or(900) as u64;
        Ok(OAuthStep::DeviceCode {
            user_code,
            verification_uri,
            interval_seconds: interval,
            expires_in_seconds: expires_in,
            state: json!({ "device_code": device_code }),
        })
    }

    async fn poll_device(&self, state: &Value) -> Result<DevicePollOutcome, OAuthError> {
        let device_code = state
            .get("device_code")
            .and_then(Value::as_str)
            .ok_or_else(|| OAuthError::new("GitHub flow state is missing device code"))?;
        let response = self
            .client
            .post(&self.token_url)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("User-Agent", COPILOT_USER_AGENT)
            .form(&[
                ("client_id", COPILOT_CLIENT_ID),
                ("device_code", device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ]);
        let (status, raw) = execute(response, "GitHub device token polling").await?;
        let value: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        if status.is_success() {
            if let Some(access_token) = optional_string(&value, "access_token") {
                let tokens = self.exchange_copilot_token(&access_token).await?;
                return Ok(DevicePollOutcome::Complete(tokens));
            }
        }
        let error = value
            .get("error")
            .and_then(Value::as_str)
            .map(sanitize_code)
            .unwrap_or_default();
        match error.as_str() {
            "authorization_pending" => Ok(DevicePollOutcome::Pending),
            "slow_down" => Ok(DevicePollOutcome::SlowDown {
                interval_seconds: positive_number(value.get("interval")).map(|n| n as u64),
            }),
            "expired_token" => Ok(DevicePollOutcome::Expired),
            "access_denied" | "authorization_denied" => {
                Err(OAuthError::new("GitHub Copilot authorization was denied"))
            }
            other if !other.is_empty() => Err(OAuthError::new(format!(
                "GitHub Copilot device flow failed: {other}"
            ))),
            _ => Err(status_error("GitHub Copilot device token polling", status, &raw)),
        }
    }

    async fn refresh(&self, credential: &Value) -> Result<OAuthTokens, OAuthError> {
        let github_token = credential_refresh_token(credential)
            .ok_or_else(|| OAuthError::new("GitHub Copilot credential has no refresh token"))?;
        self.exchange_copilot_token(&github_token).await
    }

    fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
        let token = credential_access_token(credential).unwrap_or_default();
        let mut headers = BTreeMap::new();
        if !token.is_empty() {
            headers.insert("Authorization".into(), format!("Bearer {token}"));
        }
        headers.insert("User-Agent".into(), COPILOT_USER_AGENT.into());
        headers.insert("Editor-Version".into(), COPILOT_EDITOR_VERSION.into());
        headers.insert("Editor-Plugin-Version".into(), COPILOT_PLUGIN_VERSION.into());
        headers.insert("Copilot-Integration-Id".into(), COPILOT_INTEGRATION_ID.into());
        headers.insert("X-GitHub-Api-Version".into(), COPILOT_API_VERSION.into());
        let base_url = copilot_base_url(&token, credential).or_else(|| {
            Some("https://api.individual.githubcopilot.com".to_string())
        });
        OAuthAppliedAuth {
            headers,
            base_url,
            params: BTreeMap::new(),
        }
    }
}

fn copilot_base_url(token: &str, credential: &Value) -> Option<String> {
    for part in token.split(';') {
        if let Some(value) = part.trim().strip_prefix("proxy-ep=") {
            let value = value.trim();
            if !value.is_empty() {
                let api_host = value.strip_prefix("proxy.").map(|rest| format!("api.{rest}")).unwrap_or_else(|| value.to_string());
                if !api_host.contains('/') && !api_host.chars().any(char::is_whitespace) {
                    return Some(format!("https://{api_host}"));
                }
            }
        }
    }
    credential
        .get("enterprise_domain")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|domain| format!("https://copilot-api.{domain}"))
}

const OPENAI_CLIENT_ID: &str = "dynamic_agent_client";
const OPENAI_AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const OPENAI_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const OPENAI_RESOURCE: &str = "https://api.openai.com/v1";
const OPENAI_REDIRECT_URI: &str = "http://127.0.0.1:1455/auth/callback";
const OPENAI_SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const OPENAI_DIRECT_TOKEN_SCOPE: &str = "chatgpt.tokens.use.direct";

fn openai_device_id() -> &'static str {
    static DEVICE_ID: Lazy<String> = Lazy::new(|| {
        std::env::var("ACTFORCE_OAUTH_DEVICE_ID")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
    });
    DEVICE_ID.as_str()
}

pub struct OpenAiChatGptAdapter {
    authorize_url: String,
    token_url: String,
    redirect_uri: String,
    resource: String,
    client: reqwest::Client,
}

impl OpenAiChatGptAdapter {
    pub fn new() -> Self {
        Self::with_endpoints(
            OPENAI_AUTHORIZE_URL,
            OPENAI_TOKEN_URL,
            OPENAI_REDIRECT_URI,
            OPENAI_RESOURCE,
        )
    }

    pub fn with_endpoints(
        authorize_url: impl Into<String>,
        token_url: impl Into<String>,
        redirect_uri: impl Into<String>,
        resource: impl Into<String>,
    ) -> Self {
        Self {
            authorize_url: authorize_url.into(),
            token_url: token_url.into(),
            redirect_uri: redirect_uri.into(),
            resource: resource.into(),
            client: http_client(DEFAULT_OAUTH_HTTP_TIMEOUT),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.client = http_client(timeout);
        self
    }

    async fn exchange_form(&self, form: &[(&str, String)], operation: &str, require_id_token: bool) -> Result<OAuthTokens, OAuthError> {
        let response = self.client.post(&self.token_url).form(form);
        let (status, raw) = execute(response, operation).await?;
        ensure_success(operation, status, &raw)?;
        let value = json_body(operation, &raw)?;
        if require_id_token {
            required_string(&value, "id_token", operation)?;
        }
        let access_token = required_string(&value, "access_token", operation)?;
        let refresh_token = required_string(&value, "refresh_token", operation)?;
        let expires_in = positive_number(value.get("expires_in"))
            .ok_or_else(|| OAuthError::new(format!("{operation} has invalid expires_in")))?;
        let scope = required_string(&value, "scope", operation)?;
        let scopes: Vec<&str> = scope.split_whitespace().filter(|s| !s.is_empty()).collect();
        if !scopes.contains(&OPENAI_DIRECT_TOKEN_SCOPE) {
            return Err(OAuthError::new(format!(
                "{operation} did not include {OPENAI_DIRECT_TOKEN_SCOPE}"
            )));
        }
        let mut extra = Map::new();
        extra.insert("client_id".into(), json!(OPENAI_CLIENT_ID));
        extra.insert("scopes".into(), json!(scopes));
        Ok(OAuthTokens {
            access_token,
            refresh_token: Some(refresh_token),
            expires_in_seconds: Some(expires_in),
            expires_at_ms: None,
            account_label: None,
            extra,
        })
    }
}

impl Default for OpenAiChatGptAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ProviderOAuthAdapter for OpenAiChatGptAdapter {
    fn provider_id(&self) -> &'static str {
        "openai"
    }

    fn oauth_label(&self) -> Option<&'static str> {
        Some("ChatGPT account")
    }

    fn api(&self) -> &'static str {
        "openai-responses"
    }

    async fn start(&self) -> Result<OAuthStep, OAuthError> {
        let (verifier, challenge) = generate_pkce();
        let state = random_token(32);
        let nonce = random_token(32);
        let host_id = format!("urn:uuid:{}", openai_device_id());
        let mut url = reqwest::Url::parse(&self.authorize_url)
            .map_err(|_| OAuthError::new("invalid OpenAI authorization URL"))?;
        url.query_pairs_mut()
            .append_pair("client_id", OPENAI_CLIENT_ID)
            .append_pair("agent_name_hint", "ActForce")
            .append_pair("ext_agent_host_id", &host_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &self.redirect_uri)
            .append_pair("resource", &self.resource)
            .append_pair("scope", OPENAI_SCOPE)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("nonce", &nonce);
        Ok(OAuthStep::AuthUrl {
            url: url.to_string(),
            instructions:
                "Complete sign-in in your browser. If the callback does not complete, paste the final redirect URL here."
                    .into(),
            state: json!({
                "verifier": verifier,
                "oauth_state": state,
                "redirect_uri": self.redirect_uri,
                "client_id": OPENAI_CLIENT_ID,
            }),
        })
    }

    async fn submit(&self, state: &Value, input: &str) -> Result<OAuthStep, OAuthError> {
        let expected_state = state
            .get("oauth_state")
            .and_then(Value::as_str)
            .ok_or_else(|| OAuthError::new("OpenAI flow state is missing"))?;
        let verifier = state
            .get("verifier")
            .and_then(Value::as_str)
            .ok_or_else(|| OAuthError::new("OpenAI flow state is missing verifier"))?;
        let redirect_uri = state
            .get("redirect_uri")
            .and_then(Value::as_str)
            .unwrap_or(self.redirect_uri.as_str());
        let url = reqwest::Url::parse(input.trim())
            .map_err(|_| OAuthError::new("Paste the full callback URL from the browser"))?;
        let expected = reqwest::Url::parse(redirect_uri)
            .map_err(|_| OAuthError::new("Invalid OpenAI redirect URI"))?;
        if url.origin() != expected.origin() || url.path() != expected.path() {
            return Err(OAuthError::new(format!(
                "The pasted callback URL must start with {redirect_uri}"
            )));
        }
        if let Some(error) = url
            .query_pairs()
            .find(|(key, _)| key == "error")
            .map(|(_, value)| value.into_owned())
        {
            let code = sanitize_code(&error);
            return Err(OAuthError::new(format!(
                "ChatGPT authorization failed: {code}"
            )));
        }
        let code = url
            .query_pairs()
            .find(|(key, _)| key == "code")
            .map(|(_, value)| value.into_owned())
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| OAuthError::new("Missing authorization code"))?;
        let returned_state = url
            .query_pairs()
            .find(|(key, _)| key == "state")
            .map(|(_, value)| value.into_owned())
            .ok_or_else(|| OAuthError::new("Missing OAuth state"))?;
        if returned_state != expected_state {
            return Err(OAuthError::new("OAuth state mismatch"));
        }
        let issued_client_id = url
            .query_pairs()
            .find(|(key, _)| key == "client_id")
            .map(|(_, value)| value.into_owned())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                OAuthError::new(
                    "OpenAI OAuth registration callback did not contain an issued client ID",
                )
            })?;
        let form = [
            ("grant_type", "authorization_code".to_string()),
            ("client_id", issued_client_id.clone()),
            ("code", code),
            ("code_verifier", verifier.to_string()),
            ("redirect_uri", redirect_uri.to_string()),
            ("resource", self.resource.clone()),
        ];
        let mut tokens = self
            .exchange_form(&form, "OpenAI token exchange", true)
            .await?;
        tokens
            .extra
            .insert("client_id".into(), json!(issued_client_id));
        Ok(OAuthStep::Complete {
            tokens,
            account_label: None,
        })
    }

    async fn refresh(&self, credential: &Value) -> Result<OAuthTokens, OAuthError> {
        let client_id = credential
            .get("client_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                OAuthError::new(
                    "Stored OpenAI OAuth credential does not contain an issued client ID; reconnect ChatGPT",
                )
            })?;
        let refresh_token = credential_refresh_token(credential)
            .ok_or_else(|| OAuthError::new("OpenAI credential has no refresh token"))?;
        let form = [
            ("grant_type", "refresh_token".to_string()),
            ("client_id", client_id.to_string()),
            ("refresh_token", refresh_token),
            ("resource", self.resource.clone()),
        ];
        let mut tokens = self
            .exchange_form(&form, "OpenAI token refresh", false)
            .await?;
        tokens.extra.insert("client_id".into(), json!(client_id));
        Ok(tokens)
    }

    fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
        let mut headers = BTreeMap::new();
        if let Some(token) = credential_access_token(credential) {
            headers.insert("Authorization".into(), format!("Bearer {token}"));
        }
        OAuthAppliedAuth {
            headers,
            base_url: None,
            params: BTreeMap::new(),
        }
    }
}

const OPENROUTER_AUTHORIZE_URL: &str = "https://openrouter.ai/auth";
const OPENROUTER_TOKEN_URL: &str = "https://openrouter.ai/api/v1/auth/keys";

pub struct OpenRouterAdapter {
    authorize_url: String,
    token_url: String,
    client: reqwest::Client,
}

impl OpenRouterAdapter {
    pub fn new() -> Self {
        Self::with_endpoints(OPENROUTER_AUTHORIZE_URL, OPENROUTER_TOKEN_URL)
    }

    pub fn with_endpoints(
        authorize_url: impl Into<String>,
        token_url: impl Into<String>,
    ) -> Self {
        Self {
            authorize_url: authorize_url.into(),
            token_url: token_url.into(),
            client: http_client(DEFAULT_OAUTH_HTTP_TIMEOUT),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.client = http_client(timeout);
        self
    }
}

impl Default for OpenRouterAdapter {
    fn default() -> Self {
        Self::new()
    }
}

fn parse_openrouter_code(input: &str) -> Option<String> {
    let value = input.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(url) = reqwest::Url::parse(value) {
        if let Some((_, code)) = url.query_pairs().find(|(key, _)| key == "code") {
            if !code.trim().is_empty() {
                return Some(code.into_owned());
            }
        }
    }
    if value.contains("code=") {
        if let Ok(url) = reqwest::Url::parse(&format!("http://localhost/?{value}")) {
            if let Some((_, code)) = url.query_pairs().find(|(key, _)| key == "code") {
                if !code.trim().is_empty() {
                    return Some(code.into_owned());
                }
            }
        }
    }
    Some(value.to_string())
}

#[async_trait]
impl ProviderOAuthAdapter for OpenRouterAdapter {
    fn provider_id(&self) -> &'static str {
        "openrouter"
    }

    fn oauth_label(&self) -> Option<&'static str> {
        Some("OpenRouter")
    }

    fn api(&self) -> &'static str {
        "openai-completions"
    }

    async fn start(&self) -> Result<OAuthStep, OAuthError> {
        let (verifier, challenge) = generate_pkce();
        let port = 30000 + (random_bytes(2)[0] as u32 % 20000);
        let callback_id = uuid::Uuid::new_v4();
        let callback_url = format!("http://127.0.0.1:{port}/oauth/callback/{callback_id}");
        let mut url = reqwest::Url::parse(&self.authorize_url)
            .map_err(|_| OAuthError::new("invalid OpenRouter authorization URL"))?;
        url.query_pairs_mut()
            .append_pair("callback_url", &callback_url)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(OAuthStep::AuthUrl {
            url: url.to_string(),
            instructions:
                "Complete sign-in in your browser. If the callback does not complete, paste the final redirect URL or authorization code here."
                    .into(),
            state: json!({
                "verifier": verifier,
                "redirect_uri": callback_url,
            }),
        })
    }

    async fn submit(&self, state: &Value, input: &str) -> Result<OAuthStep, OAuthError> {
        let verifier = state
            .get("verifier")
            .and_then(Value::as_str)
            .ok_or_else(|| OAuthError::new("OpenRouter flow state is missing verifier"))?;
        let code = parse_openrouter_code(input)
            .ok_or_else(|| OAuthError::new("Missing authorization code"))?;
        let body = json!({
            "code": code,
            "code_verifier": verifier,
            "code_challenge_method": "S256",
        });
        let (status, raw) = execute(
            self.client
                .post(&self.token_url)
                .header("Accept", "application/json")
                .header("Content-Type", "application/json")
                .body(body.to_string()),
            "OpenRouter OAuth key exchange",
        )
        .await?;
        ensure_success("OpenRouter OAuth key exchange", status, &raw)?;
        let value = json_body("OpenRouter OAuth key exchange", &raw)?;
        let key = required_string(&value, "key", "OpenRouter OAuth key exchange")?;
        Ok(OAuthStep::Complete {
            tokens: OAuthTokens {
                access_token: key,
                refresh_token: None,
                expires_in_seconds: None,
                expires_at_ms: None,
                account_label: None,
                extra: Map::new(),
            },
            account_label: None,
        })
    }

    async fn refresh(&self, credential: &Value) -> Result<OAuthTokens, OAuthError> {
        let access_token = credential_access_token(credential)
            .ok_or_else(|| OAuthError::new("OpenRouter credential has no key"))?;
        Ok(OAuthTokens {
            access_token,
            refresh_token: None,
            expires_in_seconds: None,
            expires_at_ms: None,
            account_label: None,
            extra: Map::new(),
        })
    }

    fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
        generic_bearer_auth(&credential_access_token(credential).unwrap_or_default())
    }
}

const XAI_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const XAI_SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const XAI_DEVICE_CODE_URL: &str = "https://auth.x.ai/oauth2/device/code";
const XAI_TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";

pub struct XaiAdapter {
    device_url: String,
    token_url: String,
    client: reqwest::Client,
}

impl XaiAdapter {
    pub fn new() -> Self {
        Self::with_endpoints(XAI_DEVICE_CODE_URL, XAI_TOKEN_URL)
    }

    pub fn with_endpoints(device_url: impl Into<String>, token_url: impl Into<String>) -> Self {
        Self {
            device_url: device_url.into(),
            token_url: token_url.into(),
            client: http_client(DEFAULT_OAUTH_HTTP_TIMEOUT),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.client = http_client(timeout);
        self
    }

    fn tokens_from_response(
        &self,
        value: &Value,
        previous_refresh: Option<&str>,
        operation: &str,
    ) -> Result<OAuthTokens, OAuthError> {
        let access_token = required_string(value, "access_token", operation)?;
        let refresh_token = optional_string(value, "refresh_token")
            .or_else(|| previous_refresh.map(str::to_owned))
            .ok_or_else(|| OAuthError::new(format!("{operation} response is missing refresh_token")))?;
        let expires_in = match value.get("expires_in") {
            None | Some(Value::Null) => 3600,
            Some(raw) => positive_number(Some(raw))
                .ok_or_else(|| OAuthError::new(format!("{operation} has invalid expires_in")))?,
        };
        Ok(OAuthTokens {
            access_token,
            refresh_token: Some(refresh_token),
            expires_in_seconds: Some(expires_in),
            expires_at_ms: None,
            account_label: None,
            extra: Map::new(),
        })
    }
}

impl Default for XaiAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ProviderOAuthAdapter for XaiAdapter {
    fn provider_id(&self) -> &'static str {
        "xai"
    }

    fn oauth_label(&self) -> Option<&'static str> {
        Some("xAI account")
    }

    fn api(&self) -> &'static str {
        "openai-responses"
    }

    async fn start(&self) -> Result<OAuthStep, OAuthError> {
        let response = self.client.post(&self.device_url).form(&[
            ("client_id", XAI_CLIENT_ID),
            ("scope", XAI_SCOPE),
            ("referrer", "pi"),
        ]);
        let (status, raw) = execute(response, "xAI device authorization").await?;
        ensure_success("xAI device authorization", status, &raw)?;
        let value = json_body("xAI device authorization", &raw)?;
        let device_code = required_string(&value, "device_code", "xAI device authorization")?;
        let user_code = required_string(&value, "user_code", "xAI device authorization")?;
        let verification_raw =
            required_string(&value, "verification_uri", "xAI device authorization")?;
        let verification_uri = trusted_verification_uri(&verification_raw, true)
            .ok_or_else(|| OAuthError::new("Untrusted verification URI in xAI OAuth response"))?;
        let verification_uri = value
            .get("verification_uri_complete")
            .and_then(Value::as_str)
            .and_then(|raw| trusted_verification_uri(raw, true))
            .unwrap_or(verification_uri);
        let interval = positive_number(value.get("interval")).unwrap_or(5) as u64;
        let expires_in = positive_number(value.get("expires_in"))
            .ok_or_else(|| OAuthError::new("xAI device authorization response is missing expires_in"))?
            as u64;
        Ok(OAuthStep::DeviceCode {
            user_code,
            verification_uri,
            interval_seconds: interval,
            expires_in_seconds: expires_in,
            state: json!({ "device_code": device_code }),
        })
    }

    async fn poll_device(&self, state: &Value) -> Result<DevicePollOutcome, OAuthError> {
        let device_code = state
            .get("device_code")
            .and_then(Value::as_str)
            .ok_or_else(|| OAuthError::new("xAI flow state is missing device code"))?;
        let response = self.client.post(&self.token_url).form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("client_id", XAI_CLIENT_ID),
            ("device_code", device_code),
        ]);
        let (status, raw) = execute(response, "xAI device token polling").await?;
        let value: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        if status.is_success() && optional_string(&value, "access_token").is_some() {
            let tokens = self.tokens_from_response(&value, None, "xAI device token polling")?;
            return Ok(DevicePollOutcome::Complete(tokens));
        }
        let error = value
            .get("error")
            .and_then(Value::as_str)
            .map(sanitize_code)
            .unwrap_or_default();
        match error.as_str() {
            "authorization_pending" => Ok(DevicePollOutcome::Pending),
            "slow_down" => Ok(DevicePollOutcome::SlowDown {
                interval_seconds: positive_number(value.get("interval")).map(|n| n as u64),
            }),
            "access_denied" | "authorization_denied" => {
                Err(OAuthError::new("xAI device authorization was denied"))
            }
            "expired_token" => Ok(DevicePollOutcome::Expired),
            other if !other.is_empty() => Err(OAuthError::new(format!(
                "xAI device token polling failed: {other}"
            ))),
            _ => Err(status_error("xAI device token polling", status, &raw)),
        }
    }

    async fn refresh(&self, credential: &Value) -> Result<OAuthTokens, OAuthError> {
        let refresh_token = credential_refresh_token(credential)
            .ok_or_else(|| OAuthError::new("xAI credential has no refresh token"))?;
        let response = self.client.post(&self.token_url).form(&[
            ("grant_type", "refresh_token"),
            ("client_id", XAI_CLIENT_ID),
            ("refresh_token", refresh_token.as_str()),
        ]);
        let (status, raw) = execute(response, "xAI token refresh").await?;
        ensure_success("xAI token refresh", status, &raw)?;
        let value = json_body("xAI token refresh", &raw)?;
        self.tokens_from_response(&value, Some(&refresh_token), "xAI token refresh")
    }

    fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
        generic_bearer_auth(&credential_access_token(credential).unwrap_or_default())
    }
}

const KIMI_CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";
const KIMI_DEFAULT_OAUTH_HOST: &str = "https://auth.kimi.com";
const KIMI_DEFAULT_INTERVAL: i64 = 5;
const KIMI_DEFAULT_EXPIRES_IN: i64 = 15 * 60;

pub struct KimiCodingAdapter {
    oauth_host: String,
    client: reqwest::Client,
}

impl KimiCodingAdapter {
    pub fn new() -> Self {
        let host = std::env::var("KIMI_CODE_OAUTH_HOST")
            .or_else(|_| std::env::var("KIMI_OAUTH_HOST"))
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| KIMI_DEFAULT_OAUTH_HOST.to_string());
        Self::with_host(host)
    }

    pub fn with_host(host: impl Into<String>) -> Self {
        let oauth_host = host.into().trim_end_matches('/').to_string();
        Self {
            oauth_host,
            client: http_client(DEFAULT_OAUTH_HTTP_TIMEOUT),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.client = http_client(timeout);
        self
    }

    fn tokens_from(&self, value: &Value, operation: &str) -> Result<OAuthTokens, OAuthError> {
        let access_token = required_string(value, "access_token", operation)?;
        let refresh_token = required_string(value, "refresh_token", operation)?;
        let expires_in = positive_number(value.get("expires_in"))
            .ok_or_else(|| OAuthError::new(format!("{operation} response missing valid expires_in")))?;
        Ok(OAuthTokens {
            access_token,
            refresh_token: Some(refresh_token),
            expires_in_seconds: Some(expires_in),
            expires_at_ms: None,
            account_label: None,
            extra: Map::new(),
        })
    }
}

impl Default for KimiCodingAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ProviderOAuthAdapter for KimiCodingAdapter {
    fn provider_id(&self) -> &'static str {
        "kimi-coding"
    }

    fn oauth_label(&self) -> Option<&'static str> {
        Some("Kimi Code")
    }

    fn api(&self) -> &'static str {
        "openai-completions"
    }

    async fn start(&self) -> Result<OAuthStep, OAuthError> {
        let url = format!("{}/api/oauth/device_authorization", self.oauth_host);
        let response = self
            .client
            .post(&url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .form(&[("client_id", KIMI_CLIENT_ID)]);
        let (status, raw) = execute(response, "Kimi Code device authorization").await?;
        ensure_success("Kimi Code device authorization", status, &raw)?;
        let value = json_body("Kimi Code device authorization", &raw)?;
        let device_code = required_string(&value, "device_code", "Kimi Code device authorization")?;
        let user_code = required_string(&value, "user_code", "Kimi Code device authorization")?;
        let verification_raw =
            required_string(&value, "verification_uri", "Kimi Code device authorization")?;
        let verification_uri = trusted_verification_uri(&verification_raw, false).ok_or_else(
            || OAuthError::new("Invalid Kimi Code device authorization response"),
        )?;
        let complete_raw = value
            .get("verification_uri_complete")
            .and_then(Value::as_str)
            .ok_or_else(|| OAuthError::new("Invalid Kimi Code device authorization response"))?;
        let verification_complete = trusted_verification_uri(complete_raw, false)
            .ok_or_else(|| OAuthError::new("Invalid Kimi Code device authorization response"))?;
        let _ = verification_uri;
        let interval =
            positive_number(value.get("interval")).unwrap_or(KIMI_DEFAULT_INTERVAL) as u64;
        let expires_in = positive_number(value.get("expires_in"))
            .unwrap_or(KIMI_DEFAULT_EXPIRES_IN) as u64;
        Ok(OAuthStep::DeviceCode {
            user_code,
            verification_uri: verification_complete,
            interval_seconds: interval,
            expires_in_seconds: expires_in,
            state: json!({ "device_code": device_code }),
        })
    }

    async fn poll_device(&self, state: &Value) -> Result<DevicePollOutcome, OAuthError> {
        let device_code = state
            .get("device_code")
            .and_then(Value::as_str)
            .ok_or_else(|| OAuthError::new("Kimi Code flow state is missing device code"))?;
        let url = format!("{}/api/oauth/token", self.oauth_host);
        let response = self
            .client
            .post(&url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .form(&[
                ("client_id", KIMI_CLIENT_ID),
                ("device_code", device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ]);
        let (status, raw) = execute(response, "Kimi Code device token polling").await?;
        if status.as_u16() >= 500 {
            return Err(status_error("Kimi Code device token polling", status, &raw));
        }
        let value: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        if status.is_success() {
            if optional_string(&value, "access_token").is_some() {
                let tokens = self.tokens_from(&value, "Kimi Code device token polling")?;
                return Ok(DevicePollOutcome::Complete(tokens));
            }
        }
        let error = value
            .get("error")
            .and_then(Value::as_str)
            .map(sanitize_code)
            .unwrap_or_default();
        match error.as_str() {
            "authorization_pending" => Ok(DevicePollOutcome::Pending),
            "slow_down" => Ok(DevicePollOutcome::SlowDown {
                interval_seconds: positive_number(value.get("interval")).map(|n| n as u64),
            }),
            "expired_token" => Ok(DevicePollOutcome::Expired),
            "access_denied" => Err(OAuthError::new("Kimi Code login was denied")),
            other if !other.is_empty() => Err(OAuthError::new(format!(
                "Kimi Code device token request failed (HTTP {}: {other})",
                status.as_u16()
            ))),
            _ => Err(status_error("Kimi Code device token polling", status, &raw)),
        }
    }

    async fn refresh(&self, credential: &Value) -> Result<OAuthTokens, OAuthError> {
        let refresh_token = credential_refresh_token(credential)
            .ok_or_else(|| OAuthError::new("Kimi Code credential has no refresh token"))?;
        let url = format!("{}/api/oauth/token", self.oauth_host);
        let mut last_error = OAuthError::new("Kimi Code token refresh failed");
        for attempt in 0..=3u32 {
            if attempt > 0 {
                let delay_ms = 1000u64.saturating_mul(1u64 << (attempt - 1).min(10));
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            let response = self
                .client
                .post(&url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .header("Accept", "application/json")
                .form(&[
                    ("client_id", KIMI_CLIENT_ID),
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token.as_str()),
                ]);
            let (status, raw) = match execute(response, "Kimi Code token refresh").await {
                Ok(result) => result,
                Err(error) => {
                    last_error = error;
                    continue;
                }
            };
            if status.is_success() {
                let value = json_body("Kimi Code token refresh", &raw)?;
                return self.tokens_from(&value, "Kimi Code token refresh");
            }
            let error = serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|value| value.get("error").and_then(Value::as_str).map(sanitize_code));
            if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
                || error.as_deref() == Some("invalid_grant")
            {
                let code = error.unwrap_or_else(|| "unauthorized".to_string());
                return Err(OAuthError::new(format!(
                    "Kimi Code token refresh unauthorized (HTTP {}: {code})",
                    status.as_u16()
                )));
            }
            if (status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
                && attempt < 3
            {
                last_error = status_error("Kimi Code token refresh", status, &raw);
                continue;
            }
            return Err(status_error("Kimi Code token refresh", status, &raw));
        }
        Err(last_error)
    }

    fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
        generic_bearer_auth(&credential_access_token(credential).unwrap_or_default())
    }
}

const META_CLIENT_ID: &str = "1031625952748946";
const META_DEVICE_URL: &str = "https://auth.meta.com/oidc/device/authorization/";
const META_TOKEN_URL: &str = "https://auth.meta.com/oidc/device/token/";
const META_MINT_URL: &str = "https://api.meta.ai/muse-code/key";
const META_API_KEY_LIFETIME_MS: i64 = 24 * 60 * 60 * 1000;

pub struct MetaAdapter {
    device_url: String,
    token_url: String,
    mint_url: String,
    client: reqwest::Client,
}

impl MetaAdapter {
    pub fn new() -> Self {
        Self::with_endpoints(META_DEVICE_URL, META_TOKEN_URL, META_MINT_URL)
    }

    pub fn with_endpoints(
        device_url: impl Into<String>,
        token_url: impl Into<String>,
        mint_url: impl Into<String>,
    ) -> Self {
        Self {
            device_url: device_url.into(),
            token_url: token_url.into(),
            mint_url: mint_url.into(),
            client: http_client(DEFAULT_OAUTH_HTTP_TIMEOUT),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.client = http_client(timeout);
        self
    }

    async fn mint_api_key(&self, identity_token: &str) -> Result<OAuthTokens, OAuthError> {
        let response = self
            .client
            .post(&self.mint_url)
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {identity_token}"))
            .header("Content-Type", "application/json")
            .header("x-api-version", "1.0.0")
            .body("{}");
        let (status, raw) = execute(response, "Meta API key mint").await?;
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(OAuthError::new(format!(
                "Meta session expired (HTTP {}); sign in again",
                status.as_u16()
            )));
        }
        ensure_success("Meta API key mint", status, &raw)?;
        let value = json_body("Meta API key mint", &raw)?;
        let api_key = required_string(&value, "api_key", "Meta API key mint")?;
        Ok(OAuthTokens {
            access_token: api_key,
            refresh_token: Some(identity_token.to_string()),
            expires_in_seconds: None,
            expires_at_ms: Some(now_ms() + META_API_KEY_LIFETIME_MS),
            account_label: None,
            extra: Map::new(),
        })
    }
}

impl Default for MetaAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ProviderOAuthAdapter for MetaAdapter {
    fn provider_id(&self) -> &'static str {
        "meta"
    }

    fn oauth_label(&self) -> Option<&'static str> {
        Some("Meta account")
    }

    fn api(&self) -> &'static str {
        "openai-responses"
    }

    async fn start(&self) -> Result<OAuthStep, OAuthError> {
        let response = self
            .client
            .post(&self.device_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .form(&[("client_id", META_CLIENT_ID)]);
        let (status, raw) = execute(response, "Meta device authorization").await?;
        ensure_success("Meta device authorization", status, &raw)?;
        let value = json_body("Meta device authorization", &raw)?;
        let device_code = required_string(&value, "device_code", "Meta device authorization")?;
        let user_code = required_string(&value, "user_code", "Meta device authorization")?;
        let verification_uri = value
            .get("verification_uri_complete")
            .and_then(Value::as_str)
            .and_then(|raw| trusted_verification_uri(raw, false))
            .or_else(|| {
                value
                    .get("verification_uri")
                    .and_then(Value::as_str)
                    .and_then(|raw| trusted_verification_uri(raw, false))
            })
            .ok_or_else(|| OAuthError::new("Invalid Meta device authorization response"))?;
        let interval = positive_number(value.get("interval")).unwrap_or(5) as u64;
        let expires_in = positive_number(value.get("expires_in")).unwrap_or(900) as u64;
        Ok(OAuthStep::DeviceCode {
            user_code,
            verification_uri,
            interval_seconds: interval,
            expires_in_seconds: expires_in,
            state: json!({ "device_code": device_code }),
        })
    }

    async fn poll_device(&self, state: &Value) -> Result<DevicePollOutcome, OAuthError> {
        let device_code = state
            .get("device_code")
            .and_then(Value::as_str)
            .ok_or_else(|| OAuthError::new("Meta flow state is missing device code"))?;
        let response = self
            .client
            .post(&self.token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device_code),
                ("client_id", META_CLIENT_ID),
            ]);
        let (status, raw) = execute(response, "Meta device token polling").await?;
        let value: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        if status.is_success() {
            if let Some(identity_token) = optional_string(&value, "access_token") {
                let tokens = self.mint_api_key(&identity_token).await?;
                return Ok(DevicePollOutcome::Complete(tokens));
            }
        }
        let error = value
            .get("error")
            .and_then(Value::as_str)
            .map(sanitize_code)
            .unwrap_or_default();
        match error.as_str() {
            "authorization_pending" => Ok(DevicePollOutcome::Pending),
            "slow_down" => Ok(DevicePollOutcome::SlowDown {
                interval_seconds: positive_number(value.get("interval")).map(|n| n as u64),
            }),
            "access_denied" => Err(OAuthError::new("Meta login was denied")),
            "expired_token" => Ok(DevicePollOutcome::Expired),
            other if !other.is_empty() => Err(OAuthError::new(format!(
                "Meta device token request failed (HTTP {}: {other})",
                status.as_u16()
            ))),
            _ => Err(status_error("Meta device token polling", status, &raw)),
        }
    }

    async fn refresh(&self, credential: &Value) -> Result<OAuthTokens, OAuthError> {
        let identity_token = credential_refresh_token(credential)
            .ok_or_else(|| OAuthError::new("Meta credential has no identity token"))?;
        self.mint_api_key(&identity_token).await
    }

    fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
        generic_bearer_auth(&credential_access_token(credential).unwrap_or_default())
    }
}

pub fn default_adapters() -> Vec<Arc<dyn ProviderOAuthAdapter>> {
    vec![
        Arc::new(AnthropicAdapter::new()),
        Arc::new(GitHubCopilotAdapter::new()),
        Arc::new(OpenAiChatGptAdapter::new()),
        Arc::new(OpenRouterAdapter::new()),
        Arc::new(XaiAdapter::new()),
        Arc::new(KimiCodingAdapter::new()),
        Arc::new(MetaAdapter::new()),
    ]
}

pub fn is_known_adapter_id(id: &str) -> bool {
    matches!(
        id,
        "anthropic"
            | "github-copilot"
            | "openai"
            | "openrouter"
            | "xai"
            | "kimi-coding"
            | "meta"
    )
}

// ---------------------------------------------------------------------------
// Flow service (shared by LlmState and ChatApiState)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct OAuthFlowStarted {
    pub flow_id: String,
    pub channel: String,
}

#[derive(Debug, Clone)]
pub enum OAuthFlowError {
    NotFound(String),
    Forbidden(String),
    BadRequest(String),
    Upstream(String),
}

impl OAuthFlowError {
    pub fn message(&self) -> &str {
        match self {
            Self::NotFound(message)
            | Self::Forbidden(message)
            | Self::BadRequest(message)
            | Self::Upstream(message) => message,
        }
    }

    pub fn status(&self) -> axum::http::StatusCode {
        match self {
            Self::NotFound(_) => axum::http::StatusCode::NOT_FOUND,
            Self::Forbidden(_) => axum::http::StatusCode::FORBIDDEN,
            Self::BadRequest(_) => axum::http::StatusCode::BAD_REQUEST,
            Self::Upstream(_) => axum::http::StatusCode::BAD_GATEWAY,
        }
    }
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct OAuthReplyRequest {
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub input: Option<String>,
}

impl OAuthReplyRequest {
    fn value(&self) -> Option<String> {
        self.value
            .clone()
            .or_else(|| self.code.clone())
            .or_else(|| self.input.clone())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }
}

#[derive(Clone)]
enum FlowPhase {
    Await {
        require_token: bool,
        allowed_values: Option<Vec<String>>,
    },
    Device {
        interval_seconds: u64,
    },
    Busy,
}

struct PendingFlow {
    flow_id: String,
    provider_id: String,
    owner_sub: String,
    adapter: Arc<dyn ProviderOAuthAdapter>,
    created_at: Instant,
    expires_at: Instant,
    state: Value,
    phase: FlowPhase,
    reply_token: String,
    initial_event: Value,
    cancel_tx: watch::Sender<bool>,
    subscribers: HashSet<u64>,
    had_subscriber: bool,
}

enum PreparedStep {
    Interactive {
        event: Value,
        state: Value,
        require_token: bool,
        allowed_values: Option<Vec<String>>,
    },
    Device {
        event: Value,
        state: Value,
        interval_seconds: u64,
    },
    Complete {
        tokens: OAuthTokens,
        account_label: Option<String>,
    },
}

fn prepare_step(step: OAuthStep, reply_token: &str) -> PreparedStep {
    match step {
        OAuthStep::AuthUrl {
            url,
            instructions,
            state,
        } => PreparedStep::Interactive {
            event: json!({
                "type": "auth",
                "url": url,
                "instructions": instructions,
                "token": reply_token,
            }),
            state,
            require_token: false,
            allowed_values: None,
        },
        OAuthStep::Prompt {
            message,
            placeholder,
            state,
        } => {
            let mut event = json!({
                "type": "prompt_request",
                "token": reply_token,
                "message": message,
            });
            if let Some(placeholder) = placeholder {
                event["placeholder"] = json!(placeholder);
            }
            PreparedStep::Interactive {
                event,
                state,
                require_token: true,
                allowed_values: None,
            }
        }
        OAuthStep::Select {
            message,
            options,
            state,
        } => {
            let allowed: Vec<String> = options.iter().map(|option| option.value.clone()).collect();
            let rendered: Vec<Value> = options
                .iter()
                .map(|option| json!({"value": option.value, "label": option.label}))
                .collect();
            PreparedStep::Interactive {
                event: json!({
                    "type": "select_request",
                    "token": reply_token,
                    "message": message,
                    "options": rendered,
                }),
                state,
                require_token: true,
                allowed_values: Some(allowed),
            }
        }
        OAuthStep::DeviceCode {
            user_code,
            verification_uri,
            interval_seconds,
            expires_in_seconds,
            state,
        } => PreparedStep::Device {
            event: json!({
                "type": "device_code",
                "userCode": user_code,
                "verificationUri": verification_uri,
                "intervalSeconds": interval_seconds,
                "expiresInSeconds": expires_in_seconds,
            }),
            state,
            interval_seconds,
        },
        OAuthStep::Complete {
            tokens,
            account_label,
        } => PreparedStep::Complete {
            tokens,
            account_label,
        },
    }
}

pub struct OAuthFlowState {
    pub hub: Arc<StreamHub>,
    db_pool: DbPool,
    adapters: HashMap<String, Arc<dyn ProviderOAuthAdapter>>,
    flows: Mutex<HashMap<String, PendingFlow>>,
    flow_ttl: Duration,
}

impl OAuthFlowState {
    pub fn new(db_pool: DbPool, hub: Arc<StreamHub>) -> Self {
        Self::with_adapters(db_pool, hub, default_adapters())
    }

    pub fn with_adapters(
        db_pool: DbPool,
        hub: Arc<StreamHub>,
        adapters: Vec<Arc<dyn ProviderOAuthAdapter>>,
    ) -> Self {
        let mut map = HashMap::new();
        for adapter in adapters {
            map.insert(adapter.provider_id().to_string(), adapter);
        }
        Self {
            hub,
            db_pool,
            adapters: map,
            flows: Mutex::new(HashMap::new()),
            flow_ttl: OAUTH_FLOW_TTL,
        }
    }

    pub fn with_flow_ttl(mut self, ttl: Duration) -> Self {
        self.flow_ttl = ttl;
        self
    }

    pub fn adapter(&self, provider_id: &str) -> Option<Arc<dyn ProviderOAuthAdapter>> {
        self.adapters.get(provider_id).cloned()
    }

    pub fn pending_flow_count(&self) -> usize {
        self.flows.lock().len()
    }

    pub fn flow_owner(&self, flow_id: &str) -> Option<String> {
        self.flows
            .lock()
            .get(flow_id)
            .map(|flow| flow.owner_sub.clone())
    }

    pub fn initial_event(&self, flow_id: &str) -> Option<Value> {
        self.flows
            .lock()
            .get(flow_id)
            .map(|flow| flow.initial_event.clone())
    }

    pub fn attach_connection(&self, flow_id: &str, conn_id: u64) {
        let mut flows = self.flows.lock();
        if let Some(flow) = flows.get_mut(flow_id) {
            flow.subscribers.insert(conn_id);
            flow.had_subscriber = true;
        }
    }

    pub fn disconnect_connection(&self, conn_id: u64) {
        let mut to_cancel = Vec::new();
        {
            let mut flows = self.flows.lock();
            for (flow_id, flow) in flows.iter_mut() {
                flow.subscribers.remove(&conn_id);
                if flow.had_subscriber && flow.subscribers.is_empty() {
                    to_cancel.push(flow_id.clone());
                }
            }
        }
        for flow_id in to_cancel {
            self.cancel_flow_internal(&flow_id);
        }
    }

    fn publish_with_initial(&self, initial: &Value, channel: &str, event: Value) {
        self.hub.ensure_channel_snapshot(channel, initial.clone());
        self.hub.publish(channel, event);
    }

    fn publish_flow_event(&self, flow_id: &str, event: Value) {
        let snapshot = self
            .flows
            .lock()
            .get(flow_id)
            .map(|flow| (flow.initial_event.clone(), format!("auth:{}", flow.flow_id)));
        if let Some((initial, channel)) = snapshot {
            self.publish_with_initial(&initial, &channel, event);
        }
    }

    fn take_flow(&self, flow_id: &str) -> Option<PendingFlow> {
        self.flows.lock().remove(flow_id)
    }

    fn cancel_flow_internal(&self, flow_id: &str) -> Option<PendingFlow> {
        let flow = self.take_flow(flow_id)?;
        let _ = flow.cancel_tx.send(true);
        self.publish_with_initial(
            &flow.initial_event,
            &format!("auth:{}", flow.flow_id),
            json!({"type": "cancelled"}),
        );
        Some(flow)
    }

    fn cancel_existing_for_owner_provider(&self, owner_sub: &str, provider_id: &str) {
        let ids: Vec<String> = self
            .flows
            .lock()
            .iter()
            .filter(|(_, flow)| flow.owner_sub == owner_sub && flow.provider_id == provider_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.cancel_flow_internal(&id);
        }
    }

    fn validate_provider_supported(&self, provider_id: &str) -> Result<Arc<dyn ProviderOAuthAdapter>, OAuthFlowError> {
        let adapter = self.adapter(provider_id).ok_or_else(|| {
            OAuthFlowError::NotFound(format!(
                "OAuth login is not supported for provider {provider_id}"
            ))
        })?;
        if !crate::model_catalog::providers()
            .iter()
            .any(|provider| provider.id == provider_id)
        {
            return Err(OAuthFlowError::NotFound(format!(
                "OAuth login is not supported for provider {provider_id}"
            )));
        }
        Ok(adapter)
    }

    pub async fn start_flow(
        self: &Arc<Self>,
        provider_id: &str,
        owner_sub: &str,
    ) -> Result<OAuthFlowStarted, OAuthFlowError> {
        let adapter = self.validate_provider_supported(provider_id)?;
        self.cancel_existing_for_owner_provider(owner_sub, provider_id);
        let step = adapter
            .start()
            .await
            .map_err(|error| OAuthFlowError::Upstream(error.message))?;
        let reply_token = random_token(24);
        let prepared = prepare_step(step, &reply_token);
        if matches!(prepared, PreparedStep::Complete { .. }) {
            return Err(OAuthFlowError::Upstream(
                "OAuth adapter did not return an authorization step".into(),
            ));
        }

        let now = Instant::now();
        let expires_at = now + self.flow_ttl;
        let flow_id = loop {
            let candidate = format!("oa_{}", random_token(24));
            if !self.flows.lock().contains_key(&candidate) {
                break candidate;
            }
        };
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let (initial_event, state, phase, reply_token) = match prepared {
            PreparedStep::Interactive {
                event,
                state,
                require_token,
                allowed_values,
            } => (
                event,
                state,
                FlowPhase::Await {
                    require_token,
                    allowed_values,
                },
                reply_token,
            ),
            PreparedStep::Device {
                event,
                state,
                interval_seconds,
            } => (
                event,
                state,
                FlowPhase::Device { interval_seconds },
                String::new(),
            ),
            PreparedStep::Complete { .. } => unreachable!(),
        };

        let flow = PendingFlow {
            flow_id: flow_id.clone(),
            provider_id: provider_id.to_string(),
            owner_sub: owner_sub.to_string(),
            adapter,
            created_at: now,
            expires_at,
            state,
            phase,
            reply_token,
            initial_event,
            cancel_tx,
            subscribers: HashSet::new(),
            had_subscriber: false,
        };
        let is_device = matches!(flow.phase, FlowPhase::Device { .. });
        let initial = flow.initial_event.clone();
        self.flows.lock().insert(flow_id.clone(), flow);
        let channel = format!("auth:{flow_id}");
        self.hub.ensure_channel_snapshot(&channel, initial.clone());
        self.spawn_timeout_watcher(flow_id.clone(), expires_at, cancel_rx);
        if is_device {
            self.spawn_device_poll(flow_id.clone());
        }
        Ok(OAuthFlowStarted { flow_id, channel })
    }

    fn spawn_timeout_watcher(
        self: &Arc<Self>,
        flow_id: String,
        expires_at: Instant,
        mut cancel_rx: watch::Receiver<bool>,
    ) {
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(expires_at));
            tokio::pin!(sleep);
            loop {
                tokio::select! {
                    _ = &mut sleep => {
                        service.expire_flow(&flow_id);
                        return;
                    }
                    result = cancel_rx.changed() => {
                        if result.is_err() || *cancel_rx.borrow() {
                            return;
                        }
                    }
                }
            }
        });
    }

    fn spawn_device_poll(self: &Arc<Self>, flow_id: String) {
        let service = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let Some((adapter, state, interval_seconds, expires_at, mut cancel_rx)) = ({
                    let flows = service.flows.lock();
                    flows.get(&flow_id).map(|flow| {
                        let interval = match flow.phase {
                            FlowPhase::Device { interval_seconds } => interval_seconds,
                            _ => 5,
                        };
                        (
                            flow.adapter.clone(),
                            flow.state.clone(),
                            interval,
                            flow.expires_at,
                            flow.cancel_tx.subscribe(),
                        )
                    })
                }) else {
                    return;
                };
                let wait = Duration::from_secs(interval_seconds.max(1));
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    result = cancel_rx.changed() => {
                        if result.is_err() || *cancel_rx.borrow() {
                            return;
                        }
                        continue;
                    }
                }
                if *cancel_rx.borrow() {
                    return;
                }
                if Instant::now() >= expires_at {
                    service.expire_flow(&flow_id);
                    return;
                }
                match adapter.poll_device(&state).await {
                    Ok(DevicePollOutcome::Pending) => {}
                    Ok(DevicePollOutcome::SlowDown { interval_seconds }) => {
                        if let Some(interval) = interval_seconds {
                            let mut flows = service.flows.lock();
                            if let Some(flow) = flows.get_mut(&flow_id) {
                                flow.phase = FlowPhase::Device {
                                    interval_seconds: interval.max(1),
                                };
                            }
                        }
                    }
                    Ok(DevicePollOutcome::Expired) => {
                        service.fail_flow(&flow_id, "OAuth device code expired");
                        return;
                    }
                    Ok(DevicePollOutcome::Complete(tokens)) => {
                        let label = tokens.account_label.clone();
                        service.publish_flow_event(
                            &flow_id,
                            json!({"type": "progress", "message": "Completing OAuth login..."}),
                        );
                        service.complete_flow(&flow_id, tokens, label).await;
                        return;
                    }
                    Err(error) => {
                        service.fail_flow(&flow_id, &error.message);
                        return;
                    }
                }
            }
        });
    }

    pub fn reply_flow(
        self: &Arc<Self>,
        flow_id: &str,
        owner_sub: &str,
        request: OAuthReplyRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), OAuthFlowError>> + Send + '_>> {
        let service = Arc::clone(self);
        let flow_id = flow_id.to_string();
        let owner_sub = owner_sub.to_string();
        Box::pin(async move {
            let value = request
                .value()
                .ok_or_else(|| OAuthFlowError::BadRequest("reply value is required".into()))?;
            let provided_token = request.token.clone();
            let (adapter, state) = {
                let mut flows = service.flows.lock();
                let Some(flow) = flows.get_mut(&flow_id) else {
                    return Err(OAuthFlowError::NotFound("OAuth flow not found".into()));
                };
                if flow.owner_sub != owner_sub {
                    return Err(OAuthFlowError::Forbidden(
                        "OAuth flow belongs to another admin".into(),
                    ));
                }
                if Instant::now() >= flow.expires_at {
                    drop(flows);
                    service.expire_flow(&flow_id);
                    return Err(OAuthFlowError::BadRequest(
                        "OAuth flow has expired".into(),
                    ));
                }
                let (require_token, allowed_values) = match &flow.phase {
                    FlowPhase::Await {
                        require_token,
                        allowed_values,
                    } => (*require_token, allowed_values.clone()),
                    FlowPhase::Busy => {
                        return Err(OAuthFlowError::BadRequest(
                            "OAuth flow is already processing a reply".into(),
                        ))
                    }
                    FlowPhase::Device { .. } => {
                        return Err(OAuthFlowError::BadRequest(
                            "OAuth flow is waiting for device authorization".into(),
                        ))
                    }
                };
                if let Some(token) = provided_token.as_deref() {
                    if token != flow.reply_token {
                        return Err(OAuthFlowError::Forbidden(
                            "invalid OAuth flow reply token".into(),
                        ));
                    }
                } else if require_token {
                    return Err(OAuthFlowError::BadRequest(
                        "OAuth flow reply token is required".into(),
                    ));
                }
                if let Some(allowed) = allowed_values.as_ref() {
                    if !allowed.iter().any(|option| option == &value) {
                        return Err(OAuthFlowError::BadRequest(
                            "invalid OAuth selection".into(),
                        ));
                    }
                }
                flow.phase = FlowPhase::Busy;
                flow.reply_token.clear();
                (flow.adapter.clone(), flow.state.clone())
            };
            service.publish_flow_event(
                &flow_id,
                json!({"type": "progress", "message": "Completing OAuth authorization..."}),
            );
            match adapter.submit(&state, &value).await {
                Ok(step) => {
                    service.apply_step(&flow_id, step).await;
                    Ok(())
                }
                Err(error) => {
                    service.fail_flow(&flow_id, &error.message);
                    Ok(())
                }
            }
        })
    }

    async fn apply_step(self: &Arc<Self>, flow_id: &str, step: OAuthStep) {
        if matches!(step, OAuthStep::Complete { .. }) {
            if let OAuthStep::Complete {
                tokens,
                account_label,
            } = step
            {
                let label = account_label.or_else(|| tokens.account_label.clone());
                self.complete_flow(flow_id, tokens, label).await;
            }
            return;
        }
        let reply_token = random_token(24);
        let prepared = prepare_step(step, &reply_token);
        let (event, state, phase, token_for_flow, is_device) = match prepared {
            PreparedStep::Interactive {
                event,
                state,
                require_token,
                allowed_values,
            } => (
                event,
                state,
                FlowPhase::Await {
                    require_token,
                    allowed_values,
                },
                reply_token,
                false,
            ),
            PreparedStep::Device {
                event,
                state,
                interval_seconds,
            } => (
                event,
                state,
                FlowPhase::Device { interval_seconds },
                String::new(),
                true,
            ),
            PreparedStep::Complete {
                tokens,
                account_label,
            } => {
                let label = account_label.or_else(|| tokens.account_label.clone());
                self.complete_flow(flow_id, tokens, label).await;
                return;
            }
        };
        let (initial, channel) = {
            let mut flows = self.flows.lock();
            let Some(flow) = flows.get_mut(flow_id) else {
                return;
            };
            flow.state = state;
            flow.phase = phase;
            flow.reply_token = token_for_flow;
            (flow.initial_event.clone(), format!("auth:{}", flow.flow_id))
        };
        self.publish_with_initial(&initial, &channel, event);
        if is_device {
            self.spawn_device_poll(flow_id.to_string());
        }
    }

    pub fn cancel_flow(&self, flow_id: &str, owner_sub: &str) -> Result<(), OAuthFlowError> {
        let flow = {
            let mut flows = self.flows.lock();
            let Some(flow) = flows.get(flow_id) else {
                return Err(OAuthFlowError::NotFound("OAuth flow not found".into()));
            };
            if flow.owner_sub != owner_sub {
                return Err(OAuthFlowError::Forbidden(
                    "OAuth flow belongs to another admin".into(),
                ));
            }
            flows.remove(flow_id).expect("flow checked above")
        };
        let _ = flow.cancel_tx.send(true);
        self.publish_with_initial(
            &flow.initial_event,
            &format!("auth:{}", flow.flow_id),
            json!({"type": "cancelled"}),
        );
        Ok(())
    }

    fn expire_flow(&self, flow_id: &str) -> Option<PendingFlow> {
        self.cancel_flow_internal(flow_id)
    }

    fn fail_flow(&self, flow_id: &str, message: &str) {
        let Some(flow) = self.take_flow(flow_id) else {
            return;
        };
        let _ = flow.cancel_tx.send(true);
        let message = sanitize_oauth_message(message);
        self.publish_with_initial(
            &flow.initial_event,
            &format!("auth:{}", flow.flow_id),
            json!({"type": "error", "message": message}),
        );
    }

    async fn complete_flow(&self, flow_id: &str, tokens: OAuthTokens, account_label: Option<String>) {
        let Some(flow) = self.take_flow(flow_id) else {
            return;
        };
        let _ = flow.cancel_tx.send(true);
        let expires_at = tokens.expiry_ms();
        let credential = build_credential(&flow.provider_id, &tokens, None);
        let provider_id = flow.provider_id.clone();
        let label = account_label.or_else(|| tokens.account_label.clone());
        let result: Result<(), String> = async {
            let provider = crate::llm::ensure_provider_for_oauth_login(&self.db_pool, &provider_id)
                .await
                .map_err(|error| sanitize_oauth_message(&format!("OAuth provider setup failed: {error}")))?;
            save_provider_oauth_credential(
                &self.db_pool,
                &provider.id,
                &credential,
                expires_at,
                label.as_deref(),
            )
            .await
            .map_err(|error| sanitize_oauth_message(&format!("failed to store OAuth credential: {error}")))?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => {
                let mut event = json!({
                    "type": "success",
                    "providerId": provider_id,
                    "authMethod": "oauth",
                });
                if let Some(label) = label {
                    event["accountLabel"] = json!(label);
                }
                self.publish_with_initial(
                    &flow.initial_event,
                    &format!("auth:{}", flow.flow_id),
                    event,
                );
            }
            Err(message) => {
                self.publish_with_initial(
                    &flow.initial_event,
                    &format!("auth:{}", flow.flow_id),
                    json!({"type": "error", "message": message}),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Credential resolution, refresh single-flight and adapter auth application
// ---------------------------------------------------------------------------

/// Process-wide per-provider refresh lock keyed by pool identity + provider id.
/// Concurrency across different pools/tests stays isolated while all callers
/// using the same database single-flight on one refresh.
static REFRESH_LOCKS: Lazy<Mutex<HashMap<(usize, String), Arc<tokio::sync::Mutex<()>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn refresh_lock(pool: &DbPool, provider_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let key = (
        crate::llm_refresh::pool_cache_identity(pool),
        provider_id.to_string(),
    );
    let mut locks = REFRESH_LOCKS.lock();
    locks
        .entry(key)
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

fn default_adapter_by_id(provider_id: &str) -> Option<Arc<dyn ProviderOAuthAdapter>> {
    default_adapters()
        .into_iter()
        .find(|adapter| adapter.provider_id() == provider_id)
}

fn adapter_from_state_or_default(
    oauth: Option<&Arc<OAuthFlowState>>,
    provider_id: &str,
) -> Option<Arc<dyn ProviderOAuthAdapter>> {
    if let Some(state) = oauth {
        if let Some(adapter) = state.adapter(provider_id) {
            return Some(adapter);
        }
    }
    default_adapter_by_id(provider_id)
}

fn infer_adapter_id(provider: &LlmProviderRow, credential: &Value) -> Option<String> {
    if let Some(id) = credential
        .get("provider")
        .or_else(|| credential.get("provider_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| is_known_adapter_id(id))
    {
        return Some(id.to_string());
    }
    if is_known_adapter_id(&provider.id) {
        return Some(provider.id.clone());
    }
    let lower_url = provider.base_url.to_ascii_lowercase();
    let by_host = if lower_url.contains("api.anthropic.com") {
        Some("anthropic")
    } else if lower_url.contains("githubcopilot.com") || lower_url.contains("github.com") {
        Some("github-copilot")
    } else if lower_url.contains("api.openai.com") {
        Some("openai")
    } else if lower_url.contains("openrouter.ai") {
        Some("openrouter")
    } else if lower_url.contains("api.x.ai") {
        Some("xai")
    } else if lower_url.contains("api.kimi.com") || lower_url.contains("auth.kimi.com") {
        Some("kimi-coding")
    } else if lower_url.contains("api.meta.ai") || lower_url.contains("auth.meta.com") {
        Some("meta")
    } else {
        None
    };
    by_host.map(str::to_string)
}

fn resolve_adapter(
    provider: &LlmProviderRow,
    credential: &Value,
    oauth: Option<&Arc<OAuthFlowState>>,
) -> Option<(String, Arc<dyn ProviderOAuthAdapter>)> {
    let id = infer_adapter_id(provider, credential)?;
    let adapter = adapter_from_state_or_default(oauth, &id)?;
    Some((id, adapter))
}

fn credentials_match(
    credential: &Value,
    expires_at: Option<i64>,
    now: i64,
) -> (Option<String>, Option<String>, Option<i64>, bool, bool) {
    let token = credential_access_token(credential);
    let refresh = credential_refresh_token(credential);
    let expires = expires_at.or_else(|| credential_expires_at_ms(credential));
    let hard_expired = expires.map(|value| value <= now).unwrap_or(false);
    let within_skew = expires
        .map(|value| value <= now.saturating_add(OAUTH_REFRESH_SKEW_MS))
        .unwrap_or(false);
    (token, refresh, expires, hard_expired, within_skew)
}

async fn mark_oauth_error(pool: &DbPool, provider_id: &str, message: &str) -> String {
    let sanitized = sanitize_oauth_message(message);
    let _ = update_provider_oauth_status(pool, provider_id, OAUTH_STATUS_ERROR, Some(&sanitized)).await;
    sanitized
}

async fn resolve_oauth_credential(
    pool: &DbPool,
    provider: &LlmProviderRow,
    oauth: Option<&Arc<OAuthFlowState>>,
) -> Result<(Value, Option<String>, i64, String, Option<String>), (String, bool)> {
    let mut record = read_provider_oauth_credential(pool, &provider.id)
        .await
        .map_err(|_| ("provider OAuth credential cannot be decrypted".to_string(), true))?
        .ok_or_else(|| ("provider OAuth login required".to_string(), true))?;
    if record.status == OAUTH_STATUS_ERROR {
        return Err(("provider OAuth credential requires login".to_string(), true));
    }
    let adapter_info = resolve_adapter(provider, &record.credential, oauth);
    let now = now_ms();
    let (mut token, mut refresh, expires, hard_expired, within_skew) =
        credentials_match(&record.credential, record.expires_at, now);
    let due = token.is_none()
        || hard_expired
        || (within_skew && refresh.is_some() && adapter_info.is_some());

    if due && refresh.is_some() && adapter_info.is_some() {
        let lock = refresh_lock(pool, &provider.id);
        let _guard = lock.lock().await;
        // Re-read after waiting: another caller may have refreshed already.
        record = read_provider_oauth_credential(pool, &provider.id)
            .await
            .map_err(|_| ("provider OAuth credential cannot be decrypted".to_string(), true))?
            .ok_or_else(|| ("provider OAuth login required".to_string(), true))?;
        if record.status == OAUTH_STATUS_ERROR {
            return Err(("provider OAuth credential requires login".to_string(), true));
        }
        let adapter_info = resolve_adapter(provider, &record.credential, oauth);
        let now = now_ms();
        let (token2, refresh2, _expires2, hard_expired2, within_skew2) =
            credentials_match(&record.credential, record.expires_at, now);
        let due2 = token2.is_none()
            || hard_expired2
            || (within_skew2 && refresh2.is_some() && adapter_info.is_some());
        if due2 && refresh2.is_some() && adapter_info.is_some() {
            let (adapter_id, adapter) = adapter_info.expect("checked above");
            let old_refresh = refresh2.clone().unwrap_or_default();
            let old_access = token2.clone().unwrap_or_default();
            let refresh_result = adapter.refresh(&record.credential).await;
            match refresh_result {
                Ok(tokens) => {
                    let credential =
                        build_credential(&adapter_id, &tokens, Some(&record.credential));
                    let expires_at = tokens.expiry_ms();
                    let label = tokens
                        .account_label
                        .clone()
                        .or_else(|| record.account_label.clone());
                    if let Err(error) = crate::llm::update_provider_oauth_credential(
                        pool,
                        &provider.id,
                        &credential,
                        expires_at,
                        label.as_deref(),
                    )
                    .await
                    {
                        let message = sanitize_with_secrets(
                            &format!("OAuth token refresh could not be stored: {error}"),
                            &[old_refresh, old_access],
                        );
                        let message = mark_oauth_error(pool, &provider.id, &message).await;
                        return Err((format!("provider OAuth login required: {message}"), true));
                    }
                    let version = crate::llm::get_provider_row(pool, &provider.id)
                        .await
                        .ok()
                        .flatten()
                        .map(|row| row.auth_version)
                        .unwrap_or(provider.auth_version + 1);
                    let token = credential_access_token(&credential)
                        .ok_or_else(|| ("provider OAuth login required".to_string(), true))?;
                    return Ok((credential, label, version, token, Some(adapter_id)));
                }
                Err(error) => {
                    let message = sanitize_with_secrets(
                        &format!("OAuth token refresh failed: {}", error.message),
                        &[old_refresh, old_access],
                    );
                    let message = mark_oauth_error(pool, &provider.id, &message).await;
                    return Err((format!("provider OAuth login required: {message}"), true));
                }
            }
        }
        token = token2;
        refresh = refresh2;
        let _ = refresh;
    }

    let token = match token {
        Some(token) => token,
        None => {
            let message = mark_oauth_error(
                pool,
                &provider.id,
                "provider OAuth credential has no access token; login required",
            )
            .await;
            return Err((message, true));
        }
    };
    let expires = record
        .expires_at
        .or_else(|| credential_expires_at_ms(&record.credential));
    if expires.is_some_and(|value| value <= now_ms()) {
        let message = mark_oauth_error(
            pool,
            &provider.id,
            "provider OAuth credential expired; login required",
        )
        .await;
        return Err((message, true));
    }
    let adapter_id = adapter_info.map(|(id, _)| id);
    Ok((
        record.credential.clone(),
        record.account_label.clone(),
        provider.auth_version,
        token,
        adapter_id,
    ))
}

pub async fn resolve_provider_auth_for_row(
    pool: &DbPool,
    provider: &LlmProviderRow,
    oauth: Option<&Arc<OAuthFlowState>>,
) -> Result<AuthResolution, (String, bool)> {
    let auth_type = provider.auth_type.as_str();
    if auth_type == AUTH_TYPE_OAUTH {
        let (credential, account_label, auth_version, token, adapter_id) =
            resolve_oauth_credential(pool, provider, oauth).await?;
        let adapter_id_str = adapter_id.clone();
        let adapter = adapter_id
            .as_deref()
            .and_then(|id| adapter_from_state_or_default(oauth, id));
        let applied = adapter
            .map(|adapter| adapter.apply_auth(&credential, &provider.base_url))
            .unwrap_or_else(|| generic_bearer_auth(&token));
        let token_hash = crate::llm::oauth_token_hash_from_credential(&credential);
        return Ok(AuthResolution {
            auth_type: AUTH_TYPE_OAUTH.to_string(),
            api_key: None,
            access_token: Some(token),
            oauth: true,
            account_label,
            headers: applied.headers,
            base_url: applied.base_url,
            params: applied.params,
            auth_version,
            oauth_token_hash: token_hash,
            adapter_id: adapter_id_str,
        });
    }
    if auth_type == AUTH_TYPE_API_KEY {
        return Ok(AuthResolution {
            auth_type: AUTH_TYPE_API_KEY.to_string(),
            api_key: provider
                .api_key
                .clone()
                .filter(|value| !value.trim().is_empty()),
            auth_version: provider.auth_version,
            ..AuthResolution::default()
        });
    }
    if auth_type == AUTH_TYPE_NONE {
        if is_known_adapter_id(&provider.id) {
            return Err((
                format!(
                    "Provider {} requires authentication; sign in again or configure an API key",
                    provider.name
                ),
                true,
            ));
        }
        return Ok(AuthResolution {
            auth_type: AUTH_TYPE_NONE.to_string(),
            auth_version: provider.auth_version,
            ..AuthResolution::default()
        });
    }
    Ok(AuthResolution {
        auth_type: auth_type.to_string(),
        auth_version: provider.auth_version,
        ..AuthResolution::default()
    })
}

/// Public credential resolution helper. `oauth` may carry injected adapters
/// (for tests) and the shared flow service; refresh locks are process-wide per
/// pool/provider so concurrent callers always single-flight.
pub async fn resolve_provider_auth(
    pool: &DbPool,
    provider_id: &str,
    oauth: Option<&Arc<OAuthFlowState>>,
) -> Result<AuthResolution, (String, bool)> {
    let provider = crate::llm::get_provider_row(pool, provider_id)
        .await
        .map_err(|_| ("provider lookup failed".to_string(), false))?
        .ok_or_else(|| ("provider not found".to_string(), false))?;
    resolve_provider_auth_for_row(pool, &provider, oauth).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use axum::body::Body;
    use axum::extract::State as AxumState;
    use axum::http::{Method, Request, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::Router;
    use serde_json::json;
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    #[derive(Clone, Debug)]
    struct MockReply {
        status: u16,
        body: String,
        delay: Duration,
    }

    impl MockReply {
        fn json(status: u16, body: Value) -> Self {
            Self {
                status,
                body: body.to_string(),
                delay: Duration::ZERO,
            }
        }

        fn text(status: u16, body: &str) -> Self {
            Self {
                status,
                body: body.to_string(),
                delay: Duration::ZERO,
            }
        }

        fn delayed(mut self, delay: Duration) -> Self {
            self.delay = delay;
            self
        }
    }

    #[derive(Clone, Debug)]
    struct CapturedRequest {
        method: String,
        path: String,
        headers: BTreeMap<String, String>,
        body: String,
    }

    #[derive(Clone)]
    struct MockState {
        replies: Arc<Mutex<VecDeque<MockReply>>>,
        requests: Arc<Mutex<Vec<CapturedRequest>>>,
    }

    async fn mock_dispatch(
        AxumState(state): AxumState<MockState>,
        req: Request<Body>,
    ) -> Response {
        let method = req.method().to_string();
        let path = req.uri().path().to_string();
        let mut headers = BTreeMap::new();
        for (name, value) in req.headers() {
            if let Ok(value) = value.to_str() {
                headers.insert(name.as_str().to_ascii_lowercase(), value.to_string());
            }
        }
        let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap_or_default();
        let body = String::from_utf8_lossy(&bytes).to_string();
        state.requests.lock().push(CapturedRequest {
            method,
            path,
            headers,
            body,
        });
        let reply = state.replies.lock().pop_front().unwrap_or(MockReply {
            status: 500,
            body: r#"{"error":"mock_exhausted"}"#.into(),
            delay: Duration::ZERO,
        });
        if !reply.delay.is_zero() {
            tokio::time::sleep(reply.delay).await;
        }
        let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (
            status,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            reply.body,
        )
            .into_response()
    }

    struct MockServer {
        base: String,
        replies: Arc<Mutex<VecDeque<MockReply>>>,
        requests: Arc<Mutex<Vec<CapturedRequest>>>,
    }

    impl MockServer {
        async fn spawn(replies: Vec<MockReply>) -> Self {
            let replies = Arc::new(Mutex::new(VecDeque::from(replies)));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let state = MockState {
                replies: replies.clone(),
                requests: requests.clone(),
            };
            let app = Router::new().fallback(mock_dispatch).with_state(state);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            Self {
                base: format!("http://{addr}"),
                replies,
                requests,
            }
        }

        fn push(&self, reply: MockReply) {
            self.replies.lock().push_back(reply);
        }

        fn requests(&self) -> Vec<CapturedRequest> {
            self.requests.lock().clone()
        }

        fn request_count(&self) -> usize {
            self.requests.lock().len()
        }
    }

    async fn test_pool() -> DbPool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::query("PRAGMA foreign_keys = ON")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    fn form_pairs(body: &str) -> BTreeMap<String, String> {
        reqwest::Url::parse(&format!("http://localhost/?{body}"))
            .map(|url| {
                url.query_pairs()
                    .map(|(key, value)| (key.into_owned(), value.into_owned()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn json_pairs(body: &str) -> BTreeMap<String, String> {
        serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|value| value.as_object().cloned())
            .map(|object| {
                object
                    .into_iter()
                    .filter_map(|(key, value)| value.as_str().map(|v| (key, v.to_string())))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn auth_query(url: &str) -> BTreeMap<String, String> {
        let url = reqwest::Url::parse(url).unwrap();
        url.query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }

    async fn call_llm(
        app: &Router,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        let body = if let Some(body) = body {
            builder = builder.header("content-type", "application/json");
            Body::from(body.to_string())
        } else {
            Body::empty()
        };
        let response = app
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }

    fn admin_token(sub: &str) -> String {
        crate::auth::test_access_token(sub, "admin")
    }

    fn user_token(sub: &str) -> String {
        crate::auth::test_access_token(sub, "user")
    }

    #[tokio::test]
    async fn anthropic_adapter_pkce_exchange_refresh_headers_and_redaction() {
        let server = MockServer::spawn(vec![
            MockReply::json(
                200,
                json!({
                    "access_token": "anthropic-access-secret",
                    "refresh_token": "anthropic-refresh-secret",
                    "expires_in": 3600,
                }),
            ),
            MockReply::json(
                200,
                json!({
                    "access_token": "anthropic-access-2",
                    "refresh_token": "anthropic-refresh-2",
                    "expires_in": 7200,
                }),
            ),
            MockReply::json(
                400,
                json!({
                    "error": "invalid_grant",
                    "error_description": "token anthropic-refresh-secret rejected",
                }),
            ),
        ])
        .await;
        let adapter = AnthropicAdapter::with_endpoints(
            format!("{}/authorize", server.base),
            format!("{}/token", server.base),
            "http://localhost/callback",
        );
        let step = adapter.start().await.unwrap();
        let (url, state) = match step {
            OAuthStep::AuthUrl { url, state, .. } => (url, state),
            other => panic!("unexpected step: {other:?}"),
        };
        let query = auth_query(&url);
        assert_eq!(query.get("client_id").map(String::as_str), Some(ANTHROPIC_CLIENT_ID));
        assert_eq!(query.get("code_challenge_method").map(String::as_str), Some("S256"));
        let expected_state = state["oauth_state"].as_str().unwrap();
        assert_eq!(query.get("state").map(String::as_str), Some(expected_state));
        assert!(query.get("code_challenge").is_some());

        let wrong_state = adapter
            .submit(
                &state,
                &format!("http://localhost/callback?code=abc&state=wrong"),
            )
            .await
            .unwrap_err();
        assert!(wrong_state.message.contains("state mismatch"), "{}", wrong_state.message);
        assert_eq!(server.request_count(), 0);

        let parsed = adapter
            .submit(
                &state,
                &format!("http://localhost/callback?code=auth-code&state={expected_state}"),
            )
            .await
            .unwrap();
        let tokens = match parsed {
            OAuthStep::Complete { tokens, .. } => tokens,
            other => panic!("unexpected step: {other:?}"),
        };
        assert_eq!(tokens.access_token, "anthropic-access-secret");
        assert_eq!(tokens.refresh_token.as_deref(), Some("anthropic-refresh-secret"));
        let requests = server.requests();
        assert_eq!(requests[0].path, "/token");
        let body = json_pairs(&requests[0].body);
        assert_eq!(body.get("grant_type").map(String::as_str), Some("authorization_code"));
        assert_eq!(body.get("code").map(String::as_str), Some("auth-code"));
        assert_eq!(body.get("code_verifier").map(String::as_str), Some(state["verifier"].as_str().unwrap()));
        assert_eq!(body.get("state").map(String::as_str), Some(expected_state));
        assert_eq!(body.get("redirect_uri").map(String::as_str), Some("http://localhost/callback"));

        let refreshed = adapter
            .refresh(&json!({"refresh_token": "anthropic-refresh-secret"}))
            .await
            .unwrap();
        assert_eq!(refreshed.access_token, "anthropic-access-2");
        assert_eq!(refreshed.refresh_token.as_deref(), Some("anthropic-refresh-2"));
        let requests = server.requests();
        let refresh_body = json_pairs(&requests[1].body);
        assert_eq!(refresh_body.get("grant_type").map(String::as_str), Some("refresh_token"));
        assert_eq!(refresh_body.get("client_id").map(String::as_str), Some(ANTHROPIC_CLIENT_ID));

        let error = adapter
            .refresh(&json!({"refresh_token": "anthropic-refresh-secret"}))
            .await
            .unwrap_err();
        assert!(error.message.contains("HTTP 400"));
        assert!(!error.message.contains("anthropic-refresh-secret"));

        let applied = adapter.apply_auth(
            &json!({"access_token": "anthropic-access-secret"}),
            "https://api.anthropic.com",
        );
        assert_eq!(
            applied.headers.get("Authorization").map(String::as_str),
            Some("Bearer anthropic-access-secret")
        );
        let beta = applied.headers.get("anthropic-beta").unwrap();
        assert!(beta.contains("claude-code-20250219"));
        assert!(beta.contains("oauth-2025-04-20"));
    }

    #[tokio::test]
    async fn github_copilot_adapter_device_pending_slow_down_exchange_and_headers() {
        let server = MockServer::spawn(vec![
            MockReply::json(
                200,
                json!({
                    "device_code": "github-device-secret",
                    "user_code": "ABCD-1234",
                    "verification_uri": "https://github.com/login/device",
                    "interval": 1,
                    "expires_in": 900,
                }),
            ),
            MockReply::json(200, json!({"error": "authorization_pending"})),
            MockReply::json(
                200,
                json!({"error": "slow_down", "interval": 3, "error_description": "slow down"}),
            ),
            MockReply::json(200, json!({"access_token": "github-user-token"})),
            MockReply::json(
                200,
                json!({
                    "token": "copilot-token;proxy-ep=proxy.enterprise.example;exp=1",
                    "expires_at": 1_800_000_000,
                }),
            ),
            MockReply::json(
                200,
                json!({
                    "token": "copilot-token-2;proxy-ep=proxy.enterprise.example;exp=2",
                    "expires_at": 1_800_003_600,
                }),
            ),
            MockReply::text(401, r#"{"error":"bad_token","detail":"github-user-token"}"#),
        ])
        .await;
        let adapter = GitHubCopilotAdapter::with_endpoints(
            format!("{}/device", server.base),
            format!("{}/token", server.base),
            format!("{}/copilot", server.base),
            None,
        );
        let step = adapter.start().await.unwrap();
        let state = match step {
            OAuthStep::DeviceCode {
                user_code,
                verification_uri,
                interval_seconds,
                expires_in_seconds,
                state,
            } => {
                assert_eq!(user_code, "ABCD-1234");
                assert_eq!(verification_uri, "https://github.com/login/device");
                assert_eq!(interval_seconds, 1);
                assert_eq!(expires_in_seconds, 900);
                state
            }
            other => panic!("unexpected step: {other:?}"),
        };
        assert!(matches!(
            adapter.poll_device(&state).await.unwrap(),
            DevicePollOutcome::Pending
        ));
        match adapter.poll_device(&state).await.unwrap() {
            DevicePollOutcome::SlowDown { interval_seconds } => {
                assert_eq!(interval_seconds, Some(3))
            }
            other => panic!("unexpected poll outcome: {other:?}"),
        }
        let tokens = match adapter.poll_device(&state).await.unwrap() {
            DevicePollOutcome::Complete(tokens) => tokens,
            other => panic!("unexpected poll outcome: {other:?}"),
        };
        assert!(tokens.access_token.starts_with("copilot-token"));
        assert_eq!(tokens.refresh_token.as_deref(), Some("github-user-token"));
        assert_eq!(tokens.expires_at_ms, Some(1_800_000_000_000));
        let requests = server.requests();
        assert_eq!(requests[0].path, "/device");
        let device_form = form_pairs(&requests[0].body);
        assert_eq!(device_form.get("client_id").map(String::as_str), Some(COPILOT_CLIENT_ID));
        assert_eq!(device_form.get("scope").map(String::as_str), Some("read:user"));
        let copilot_request = &requests[4];
        assert_eq!(copilot_request.path, "/copilot");
        assert_eq!(
            copilot_request.headers.get("authorization").map(String::as_str),
            Some("Bearer github-user-token")
        );
        assert_eq!(
            copilot_request.headers.get("editor-version").map(String::as_str),
            Some(COPILOT_EDITOR_VERSION)
        );

        let applied = adapter.apply_auth(&tokens_to_value(&tokens), "https://api.individual.githubcopilot.com");
        assert_eq!(
            applied.base_url.as_deref(),
            Some("https://api.enterprise.example")
        );
        assert_eq!(
            applied.headers.get("User-Agent").map(String::as_str),
            Some(COPILOT_USER_AGENT)
        );
        assert_eq!(
            applied.headers.get("Copilot-Integration-Id").map(String::as_str),
            Some(COPILOT_INTEGRATION_ID)
        );

        let refreshed = adapter
            .refresh(&json!({
                "access_token": tokens.access_token,
                "refresh_token": "github-user-token",
            }))
            .await
            .unwrap();
        assert_eq!(refreshed.access_token, "copilot-token-2;proxy-ep=proxy.enterprise.example;exp=2");
        let error = adapter
            .refresh(&json!({"refresh_token": "github-user-token"}))
            .await
            .unwrap_err();
        assert!(error.message.contains("HTTP 401"));
        assert!(!error.message.contains("github-user-token"));
    }

    fn tokens_to_value(tokens: &OAuthTokens) -> Value {
        build_credential("github-copilot", tokens, None)
    }

    #[tokio::test]
    async fn openai_adapter_callback_exchange_refresh_and_validation() {
        let redirect = "http://127.0.0.1:1455/auth/callback";
        let server = MockServer::spawn(vec![
            MockReply::json(
                200,
                json!({
                    "access_token": "openai-access-secret",
                    "refresh_token": "openai-refresh-secret",
                    "id_token": "id-token",
                    "expires_in": 3600,
                    "scope": "openid profile offline_access resource.invoke chatgpt.tokens.use.direct",
                }),
            ),
            MockReply::json(
                200,
                json!({
                    "access_token": "openai-access-2",
                    "refresh_token": "openai-refresh-2",
                    "expires_in": 7200,
                    "scope": "openid chatgpt.tokens.use.direct",
                }),
            ),
            MockReply::json(
                200,
                json!({
                    "access_token": "openai-access-3",
                    "refresh_token": "openai-refresh-3",
                    "expires_in": 7200,
                    "scope": "openid",
                }),
            ),
        ])
        .await;
        let adapter = OpenAiChatGptAdapter::with_endpoints(
            format!("{}/authorize", server.base),
            format!("{}/token", server.base),
            redirect,
            "https://api.openai.com/v1",
        );
        let step = adapter.start().await.unwrap();
        let (url, state) = match step {
            OAuthStep::AuthUrl { url, state, .. } => (url, state),
            other => panic!("unexpected step: {other:?}"),
        };
        let query = auth_query(&url);
        assert_eq!(query.get("client_id").map(String::as_str), Some(OPENAI_CLIENT_ID));
        assert!(query.get("ext_agent_host_id").unwrap().starts_with("urn:uuid:"));
        let expected_state = state["oauth_state"].as_str().unwrap();
        let wrong = adapter
            .submit(
                &state,
                &format!("{redirect}?code=abc&state=wrong&client_id=issued-client"),
            )
            .await
            .unwrap_err();
        assert!(wrong.message.contains("state mismatch"));
        let parsed = adapter
            .submit(
                &state,
                &format!("{redirect}?code=code-1&state={expected_state}&client_id=issued-client"),
            )
            .await
            .unwrap();
        let tokens = match parsed {
            OAuthStep::Complete { tokens, .. } => tokens,
            other => panic!("unexpected step: {other:?}"),
        };
        assert_eq!(tokens.access_token, "openai-access-secret");
        assert_eq!(tokens.extra.get("client_id").and_then(Value::as_str), Some("issued-client"));
        let requests = server.requests();
        let first = form_pairs(&requests[0].body);
        assert_eq!(first.get("grant_type").map(String::as_str), Some("authorization_code"));
        assert_eq!(first.get("client_id").map(String::as_str), Some("issued-client"));
        assert_eq!(first.get("redirect_uri").map(String::as_str), Some(redirect));
        assert_eq!(first.get("resource").map(String::as_str), Some("https://api.openai.com/v1"));
        assert!(first.get("code_verifier").is_some());

        let credential = build_credential("openai", &tokens, None);
        let refreshed = adapter.refresh(&credential).await.unwrap();
        assert_eq!(refreshed.access_token, "openai-access-2");
        let second = form_pairs(&server.requests()[1].body);
        assert_eq!(second.get("grant_type").map(String::as_str), Some("refresh_token"));
        assert_eq!(second.get("client_id").map(String::as_str), Some("issued-client"));
        assert_eq!(
            second.get("refresh_token").map(String::as_str),
            Some("openai-refresh-secret")
        );

        let credential_missing_scope = build_credential(
            "openai",
            &OAuthTokens {
                access_token: "openai-access-secret".into(),
                refresh_token: Some("openai-refresh-secret".into()),
                expires_in_seconds: Some(3600),
                expires_at_ms: None,
                account_label: None,
                extra: {
                    let mut map = Map::new();
                    map.insert("client_id".into(), json!("issued-client"));
                    map
                },
            },
            None,
        );
        let error = adapter.refresh(&credential_missing_scope).await.unwrap_err();
        assert!(error.message.contains(OPENAI_DIRECT_TOKEN_SCOPE));
        assert!(!error.message.contains("openai-refresh-secret"));
    }

    #[tokio::test]
    async fn openrouter_adapter_pkce_exchange_and_permanent_key() {
        let server = MockServer::spawn(vec![MockReply::json(
            200,
            json!({"key": "openrouter-permanent-key"}),
        )])
        .await;
        let adapter = OpenRouterAdapter::with_endpoints(
            format!("{}/auth", server.base),
            format!("{}/keys", server.base),
        );
        let step = adapter.start().await.unwrap();
        let (url, state) = match step {
            OAuthStep::AuthUrl { url, state, .. } => (url, state),
            other => panic!("unexpected step: {other:?}"),
        };
        let query = auth_query(&url);
        assert!(query.get("callback_url").unwrap().starts_with("http://127.0.0.1:"));
        assert_eq!(query.get("code_challenge_method").map(String::as_str), Some("S256"));
        let result = adapter
            .submit(&state, "http://127.0.0.1:30000/callback?code=or-code")
            .await
            .unwrap();
        let tokens = match result {
            OAuthStep::Complete { tokens, .. } => tokens,
            other => panic!("unexpected step: {other:?}"),
        };
        assert_eq!(tokens.access_token, "openrouter-permanent-key");
        assert!(tokens.refresh_token.is_none());
        assert!(tokens.expiry_ms().is_none());
        let body = json_pairs(&server.requests()[0].body);
        assert_eq!(body.get("code").map(String::as_str), Some("or-code"));
        assert_eq!(body.get("code_challenge_method").map(String::as_str), Some("S256"));
        assert_eq!(body.get("code_verifier").map(String::as_str), Some(state["verifier"].as_str().unwrap()));
        let applied = adapter.apply_auth(&tokens_to_value(&tokens), "");
        assert_eq!(
            applied.headers.get("Authorization").map(String::as_str),
            Some("Bearer openrouter-permanent-key")
        );
    }

    #[tokio::test]
    async fn xai_adapter_device_flow_pending_slow_down_refresh_and_https_validation() {
        let server = MockServer::spawn(vec![
            MockReply::json(
                200,
                json!({
                    "device_code": "xai-device-secret",
                    "user_code": "XAI-1234",
                    "verification_uri": "https://auth.x.ai/device",
                    "interval": 1,
                    "expires_in": 600,
                }),
            ),
            MockReply::json(400, json!({"error": "authorization_pending"})),
            MockReply::json(200, json!({"error": "slow_down", "interval": 2})),
            MockReply::json(
                200,
                json!({
                    "access_token": "xai-access-secret",
                    "refresh_token": "xai-refresh-secret",
                    "expires_in": 3600,
                }),
            ),
            MockReply::json(
                200,
                json!({
                    "access_token": "xai-access-2",
                    "expires_in": 7200,
                }),
            ),
            MockReply::json(400, json!({"error": "access_denied"})),
        ])
        .await;
        let adapter = XaiAdapter::with_endpoints(
            format!("{}/device", server.base),
            format!("{}/token", server.base),
        );
        let state = match adapter.start().await.unwrap() {
            OAuthStep::DeviceCode {
                user_code,
                interval_seconds,
                state,
                ..
            } => {
                assert_eq!(user_code, "XAI-1234");
                assert_eq!(interval_seconds, 1);
                state
            }
            other => panic!("unexpected step: {other:?}"),
        };
        assert!(matches!(
            adapter.poll_device(&state).await.unwrap(),
            DevicePollOutcome::Pending
        ));
        match adapter.poll_device(&state).await.unwrap() {
            DevicePollOutcome::SlowDown { interval_seconds } => assert_eq!(interval_seconds, Some(2)),
            other => panic!("unexpected poll: {other:?}"),
        }
        let tokens = match adapter.poll_device(&state).await.unwrap() {
            DevicePollOutcome::Complete(tokens) => tokens,
            other => panic!("unexpected poll: {other:?}"),
        };
        assert_eq!(tokens.access_token, "xai-access-secret");
        assert_eq!(tokens.refresh_token.as_deref(), Some("xai-refresh-secret"));
        let start_form = form_pairs(&server.requests()[0].body);
        assert_eq!(start_form.get("client_id").map(String::as_str), Some(XAI_CLIENT_ID));
        assert_eq!(start_form.get("referrer").map(String::as_str), Some("pi"));
        let refreshed = adapter
            .refresh(&json!({"refresh_token": "xai-refresh-secret"}))
            .await
            .unwrap();
        assert_eq!(refreshed.access_token, "xai-access-2");
        assert_eq!(refreshed.refresh_token.as_deref(), Some("xai-refresh-secret"));
        let error = adapter.poll_device(&state).await.unwrap_err();
        assert!(error.message.contains("denied"), "{}", error.message);

        let untrusted_server = MockServer::spawn(vec![MockReply::json(
            200,
            json!({
                "device_code": "d",
                "user_code": "U",
                "verification_uri": "http://insecure.example/device",
                "expires_in": 600,
            }),
        )])
        .await;
        let untrusted = XaiAdapter::with_endpoints(
            format!("{}/device", untrusted_server.base),
            format!("{}/token", untrusted_server.base),
        );
        let error = untrusted.start().await.unwrap_err();
        assert!(error.message.contains("Untrusted verification URI"));
    }

    #[tokio::test]
    async fn kimi_adapter_device_flow_expiry_refresh_and_unauthorized_redaction() {
        let server = MockServer::spawn(vec![
            MockReply::json(
                200,
                json!({
                    "device_code": "kimi-device-secret",
                    "user_code": "KIMI-1234",
                    "verification_uri": "https://auth.kimi.com/device",
                    "verification_uri_complete": "https://auth.kimi.com/device?code=KIMI-1234",
                    "interval": 1,
                    "expires_in": 900,
                }),
            ),
            MockReply::json(200, json!({"error": "authorization_pending"})),
            MockReply::json(200, json!({"error": "slow_down", "interval": 2})),
            MockReply::json(
                200,
                json!({
                    "access_token": "kimi-access-secret",
                    "refresh_token": "kimi-refresh-secret",
                    "expires_in": 3600,
                }),
            ),
            MockReply::json(
                200,
                json!({
                    "access_token": "kimi-access-2",
                    "refresh_token": "kimi-refresh-2",
                    "expires_in": 7200,
                }),
            ),
            MockReply::json(401, json!({"error":"invalid_grant","error_description":"kimi-refresh-secret"})),
            MockReply::json(200, json!({"error": "expired_token"})),
        ])
        .await;
        let adapter = KimiCodingAdapter::with_host(server.base.clone());
        let state = match adapter.start().await.unwrap() {
            OAuthStep::DeviceCode {
                user_code,
                verification_uri,
                interval_seconds,
                state,
                ..
            } => {
                assert_eq!(user_code, "KIMI-1234");
                assert_eq!(verification_uri, "https://auth.kimi.com/device?code=KIMI-1234");
                assert_eq!(interval_seconds, 1);
                state
            }
            other => panic!("unexpected step: {other:?}"),
        };
        let requests = server.requests();
        assert_eq!(requests[0].path, "/api/oauth/device_authorization");
        let start_form = form_pairs(&requests[0].body);
        assert_eq!(start_form.get("client_id").map(String::as_str), Some(KIMI_CLIENT_ID));
        assert!(matches!(
            adapter.poll_device(&state).await.unwrap(),
            DevicePollOutcome::Pending
        ));
        match adapter.poll_device(&state).await.unwrap() {
            DevicePollOutcome::SlowDown { interval_seconds } => assert_eq!(interval_seconds, Some(2)),
            other => panic!("unexpected poll: {other:?}"),
        }
        let tokens = match adapter.poll_device(&state).await.unwrap() {
            DevicePollOutcome::Complete(tokens) => tokens,
            other => panic!("unexpected poll: {other:?}"),
        };
        assert_eq!(tokens.access_token, "kimi-access-secret");
        let refreshed = adapter
            .refresh(&json!({"refresh_token": "kimi-refresh-secret"}))
            .await
            .unwrap();
        assert_eq!(refreshed.access_token, "kimi-access-2");
        let requests = server.requests();
        assert_eq!(requests[3].path, "/api/oauth/token");
        assert_eq!(requests[4].path, "/api/oauth/token");
        let refresh_form = form_pairs(&requests[4].body);
        assert_eq!(refresh_form.get("grant_type").map(String::as_str), Some("refresh_token"));
        assert_eq!(refresh_form.get("refresh_token").map(String::as_str), Some("kimi-refresh-secret"));

        let error = adapter
            .refresh(&json!({"refresh_token": "kimi-refresh-secret"}))
            .await
            .unwrap_err();
        assert!(error.message.contains("unauthorized"));
        assert!(!error.message.contains("kimi-refresh-secret"));
        assert!(matches!(
            adapter.poll_device(&state).await.unwrap(),
            DevicePollOutcome::Expired
        ));
    }

    #[tokio::test]
    async fn meta_adapter_device_flow_mints_key_and_re_mints_on_refresh() {
        let server = MockServer::spawn(vec![
            MockReply::json(
                200,
                json!({
                    "device_code": "meta-device-secret",
                    "user_code": "META-1234",
                    "verification_uri_complete": "https://auth.meta.com/device?code=META-1234",
                    "interval": 1,
                    "expires_in": 900,
                }),
            ),
            MockReply::json(200, json!({"error": "authorization_pending"})),
            MockReply::json(200, json!({"access_token": "meta-identity-secret"})),
            MockReply::json(200, json!({"api_key": "meta-api-key-secret"})),
            MockReply::json(200, json!({"api_key": "meta-api-key-2"})),
            MockReply::json(401, json!({"detail": "meta-identity-secret expired"})),
        ])
        .await;
        let adapter = MetaAdapter::with_endpoints(
            format!("{}/device", server.base),
            format!("{}/token", server.base),
            format!("{}/key", server.base),
        );
        let state = match adapter.start().await.unwrap() {
            OAuthStep::DeviceCode {
                user_code,
                verification_uri,
                state,
                ..
            } => {
                assert_eq!(user_code, "META-1234");
                assert_eq!(verification_uri, "https://auth.meta.com/device?code=META-1234");
                state
            }
            other => panic!("unexpected step: {other:?}"),
        };
        assert!(matches!(
            adapter.poll_device(&state).await.unwrap(),
            DevicePollOutcome::Pending
        ));
        let tokens = match adapter.poll_device(&state).await.unwrap() {
            DevicePollOutcome::Complete(tokens) => tokens,
            other => panic!("unexpected poll: {other:?}"),
        };
        assert_eq!(tokens.access_token, "meta-api-key-secret");
        assert_eq!(tokens.refresh_token.as_deref(), Some("meta-identity-secret"));
        assert!(tokens.expires_at_ms.unwrap() > now_ms() + 23 * 60 * 60 * 1000);
        let requests = server.requests();
        assert_eq!(requests[3].path, "/key");
        assert_eq!(
            requests[3].headers.get("authorization").map(String::as_str),
            Some("Bearer meta-identity-secret")
        );
        assert_eq!(requests[3].headers.get("x-api-version").map(String::as_str), Some("1.0.0"));
        assert_eq!(requests[3].body, "{}");

        let refreshed = adapter
            .refresh(&json!({"refresh_token": "meta-identity-secret"}))
            .await
            .unwrap();
        assert_eq!(refreshed.access_token, "meta-api-key-2");
        assert_eq!(refreshed.refresh_token.as_deref(), Some("meta-identity-secret"));
        let error = adapter
            .refresh(&json!({"refresh_token": "meta-identity-secret"}))
            .await
            .unwrap_err();
        assert!(error.message.contains("Meta session expired"));
        assert!(!error.message.contains("meta-identity-secret"));
    }

    struct PromptSelectAdapter;

    #[async_trait]
    impl ProviderOAuthAdapter for PromptSelectAdapter {
        fn provider_id(&self) -> &'static str {
            "anthropic"
        }
        fn oauth_label(&self) -> Option<&'static str> {
            Some("Claude account")
        }
        fn api(&self) -> &'static str {
            "anthropic-messages"
        }
        async fn start(&self) -> Result<OAuthStep, OAuthError> {
            Ok(OAuthStep::Prompt {
                message: "Account identifier".into(),
                placeholder: Some("alice".into()),
                state: json!({"stage": "prompt"}),
            })
        }
        async fn submit(&self, state: &Value, input: &str) -> Result<OAuthStep, OAuthError> {
            match state.get("stage").and_then(Value::as_str) {
                Some("prompt") => {
                    if input == "alice" {
                        Ok(OAuthStep::Select {
                            message: "Pick a workspace".into(),
                            options: vec![
                                OAuthPromptOption {
                                    value: "a".into(),
                                    label: "Workspace A".into(),
                                },
                                OAuthPromptOption {
                                    value: "b".into(),
                                    label: "Workspace B".into(),
                                },
                            ],
                            state: json!({"stage": "select"}),
                        })
                    } else {
                        Err(OAuthError::new("unknown account"))
                    }
                }
                Some("select") if input == "b" => Ok(OAuthStep::Complete {
                    tokens: OAuthTokens {
                        access_token: "prompt-access-secret".into(),
                        refresh_token: Some("prompt-refresh-secret".into()),
                        expires_in_seconds: Some(3600),
                        expires_at_ms: None,
                        account_label: Some("alice@example.com".into()),
                        extra: Map::new(),
                    },
                    account_label: Some("alice@example.com".into()),
                }),
                _ => Err(OAuthError::new("invalid selection")),
            }
        }
        fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
            generic_bearer_auth(&credential_access_token(credential).unwrap_or_default())
        }
    }

    struct StaticAuthAdapter {
        base_override: String,
    }

    #[async_trait]
    impl ProviderOAuthAdapter for StaticAuthAdapter {
        fn provider_id(&self) -> &'static str {
            "anthropic"
        }
        fn api(&self) -> &'static str {
            "anthropic-messages"
        }
        async fn start(&self) -> Result<OAuthStep, OAuthError> {
            Err(OAuthError::new("not used"))
        }
        fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
            let mut headers = BTreeMap::new();
            headers.insert(
                "Authorization".into(),
                format!(
                    "Bearer {}",
                    credential_access_token(credential).unwrap_or_default()
                ),
            );
            headers.insert("X-OAuth-Test".into(), "yes".into());
            OAuthAppliedAuth {
                headers,
                base_url: Some(self.base_override.clone()),
                params: BTreeMap::new(),
            }
        }
    }

    struct FlowStaticAuthAdapter {
        base_override: String,
    }

    #[async_trait]
    impl ProviderOAuthAdapter for FlowStaticAuthAdapter {
        fn provider_id(&self) -> &'static str {
            "anthropic"
        }
        fn oauth_label(&self) -> Option<&'static str> {
            Some("Claude account")
        }
        fn api(&self) -> &'static str {
            "anthropic-messages"
        }
        async fn start(&self) -> Result<OAuthStep, OAuthError> {
            Ok(OAuthStep::AuthUrl {
                url: "https://claude.ai/oauth/authorize?state=integration".into(),
                instructions: "Complete login".into(),
                state: json!({"flow": "integration"}),
            })
        }
        async fn submit(&self, _state: &Value, _input: &str) -> Result<OAuthStep, OAuthError> {
            Ok(OAuthStep::Complete {
                tokens: OAuthTokens {
                    access_token: "login-access-secret".into(),
                    refresh_token: Some("login-refresh-secret".into()),
                    expires_in_seconds: Some(3600),
                    expires_at_ms: None,
                    account_label: Some("integration@example.com".into()),
                    extra: Map::new(),
                },
                account_label: Some("integration@example.com".into()),
            })
        }
        async fn refresh(&self, credential: &Value) -> Result<OAuthTokens, OAuthError> {
            let refresh = credential_refresh_token(credential).unwrap_or_default();
            let access = credential_access_token(credential).unwrap_or_default();
            Err(OAuthError::new(format!(
                "simulated refresh rejection for {refresh} and {access}"
            )))
        }
        fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
            let token = credential_access_token(credential).unwrap_or_default();
            let mut headers = BTreeMap::new();
            headers.insert("Authorization".into(), format!("Bearer {token}"));
            headers.insert(
                "anthropic-beta".into(),
                "claude-code-20250219,oauth-2025-04-20".into(),
            );
            headers.insert("user-agent".into(), "claude-cli/2.1.0".into());
            headers.insert("x-app".into(), "cli".into());
            headers.insert("X-OAuth-Test".into(), "yes".into());
            OAuthAppliedAuth {
                headers,
                base_url: Some(self.base_override.clone()),
                params: BTreeMap::new(),
            }
        }
    }

    fn provider_create(name: &str, base_url: &str, api: &str, key: Option<&str>) -> crate::llm::ProviderCreate {
        crate::llm::ProviderCreate {
            name: name.into(),
            api: Some(api.into()),
            base_url: base_url.into(),
            api_key: key.map(str::to_string),
            headers: Some(json!({})),
            compat: Some(json!({})),
            is_enabled: Some(true),
            sort_order: None,
        }
    }

    fn model_create(model_id: &str) -> crate::llm::ModelCreate {
        crate::llm::ModelCreate {
            model_id: model_id.into(),
            name: Some(model_id.into()),
            api: None,
            base_url: None,
            reasoning: None,
            input: None,
            input_limits: None,
            context_window: None,
            max_tokens: None,
            cost: None,
            cost_tiers: None,
            headers: None,
            compat: None,
            thinking_level_map: None,
            is_enabled: Some(true),
            sort_order: None,
        }
    }

    fn drain_rx(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(value) = rx.try_recv() {
            out.push(value);
        }
        out
    }

    #[tokio::test]
    async fn flow_routes_permissions_ownership_success_and_secret_safety() {
        let pool = test_pool().await;
        let token_server = MockServer::spawn(vec![MockReply::json(
            200,
            json!({
                "access_token": "flow-access-secret",
                "refresh_token": "flow-refresh-secret",
                "expires_in": 3600,
            }),
        )])
        .await;
        let adapter = AnthropicAdapter::with_endpoints(
            format!("{}/authorize", token_server.base),
            format!("{}/token", token_server.base),
            "https://platform.claude.com/oauth/code/callback",
        );
        let hub = Arc::new(StreamHub::new());
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            hub.clone(),
            vec![Arc::new(adapter) as Arc<dyn ProviderOAuthAdapter>],
        ));

        // Pre-create a catalog provider with a model and refresh state so we can
        // verify OAuth login reuses it and invalidates refresh/cache state.
        let provider = crate::llm::create_provider(
            &pool,
            provider_create("Anthropic", "https://api.anthropic.com", "anthropic-messages", Some("old-key")),
            "admin",
        )
        .await
        .unwrap();
        let model = crate::llm::create_model(&pool, &provider.id, model_create("claude-test"), "admin")
            .await
            .unwrap();
        crate::llm::record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();
        let provider_row_before = crate::llm::get_provider_row(&pool, &provider.id)
            .await
            .unwrap()
            .unwrap();
        let revision_before = crate::llm::llm_cache_revision();

        let app = Router::new().nest(
            "/api/llm",
            crate::llm::router().with_state(crate::llm::LlmState::new(pool.clone(), oauth.clone())),
        );
        let admin1 = admin_token("admin-1");
        let admin2 = admin_token("admin-2");
        let user = user_token("user-1");

        let (status, _) = call_llm(&app, Method::POST, "/api/llm/oauth/anthropic/start", None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) =
            call_llm(&app, Method::POST, "/api/llm/oauth/anthropic/start", Some(&user), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) =
            call_llm(&app, Method::POST, "/api/llm/oauth/not-a-provider/start", Some(&admin1), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(oauth.pending_flow_count(), 0);

        let (status, started) =
            call_llm(&app, Method::POST, "/api/llm/oauth/anthropic/start", Some(&admin1), None).await;
        assert_eq!(status, StatusCode::OK, "{started}");
        let flow_id = started["flowId"].as_str().unwrap().to_string();
        let channel = started["channel"].as_str().unwrap().to_string();
        assert_eq!(channel, format!("auth:{flow_id}"));
        assert_eq!(oauth.pending_flow_count(), 1);

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        hub.subscribe(1, &channel, None, &tx);
        let frames = drain_rx(&mut rx);
        assert!(!frames.is_empty());
        let initial = frames
            .iter()
            .find_map(|frame| (frame["data"]["type"] == "auth").then_some(frame["data"].clone()))
            .expect("initial auth event");
        assert!(initial["url"].as_str().unwrap().starts_with(&format!("{}/authorize", token_server.base)));
        let reply_token = initial["token"].as_str().unwrap().to_string();
        let state = auth_query(initial["url"].as_str().unwrap())["state"].clone();

        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin2),
            Some(json!({"token": reply_token, "value": "bad"})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/cancel"),
            Some(&admin2),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&user),
            Some(json!({"token": reply_token, "value": "bad"})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(token_server.request_count(), 0);

        let callback = format!(
            "https://platform.claude.com/oauth/code/callback?code=flow-code&state={state}"
        );
        let (status, body) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin1),
            Some(json!({"token": reply_token, "value": callback})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(oauth.pending_flow_count(), 0);
        assert_eq!(token_server.request_count(), 1);

        // Success frame published and contains no credential material.
        let frames = drain_rx(&mut rx);
        let success = frames
            .iter()
            .find_map(|frame| (frame["data"]["type"] == "success").then_some(frame["data"].clone()))
            .expect("success event");
        assert_eq!(success["providerId"], "anthropic");
        assert_eq!(success["authMethod"], "oauth");
        let all_events = frames.iter().map(|frame| frame.to_string()).collect::<Vec<_>>().join("\n");
        assert!(!all_events.contains("flow-access-secret"));
        assert!(!all_events.contains("flow-refresh-secret"));

        // Existing provider and model retained, credential encrypted and auth switched.
        let row = crate::llm::get_provider_row(&pool, &provider.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.id, provider.id);
        assert_eq!(row.auth_type, AUTH_TYPE_OAUTH);
        assert_eq!(row.api_key, None);
        assert!(row.auth_version > provider_row_before.auth_version);
        let providers = crate::llm::list_providers(&pool, true).await.unwrap();
        let view = providers.iter().find(|p| p.id == provider.id).unwrap();
        assert!(view.oauth_connected);
        assert_eq!(view.oauth_status, "connected");
        assert_eq!(view.models.len(), 1);
        assert_eq!(view.models[0].id, model.id);
        assert!(crate::llm::read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
        assert!(crate::llm::llm_cache_revision() > revision_before);
        let ciphertext: String = sqlx::query_scalar(
            "SELECT credential_ciphertext FROM llm_provider_oauth WHERE provider_id = ?",
        )
        .bind(&provider.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(ciphertext.starts_with("v1:"));
        let serialized = serde_json::to_string(&providers).unwrap();
        for secret in [
            "flow-access-secret",
            "flow-refresh-secret",
            "old-key",
            &ciphertext,
        ] {
            assert!(!serialized.contains(secret));
        }
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin1),
            Some(json!({"token": reply_token, "value": "again"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn flow_prompt_select_tokens_single_use_and_owner_isolation() {
        let pool = test_pool().await;
        let hub = Arc::new(StreamHub::new());
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            hub.clone(),
            vec![Arc::new(PromptSelectAdapter) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let app = Router::new().nest(
            "/api/llm",
            crate::llm::router().with_state(crate::llm::LlmState::new(pool.clone(), oauth.clone())),
        );
        let admin1 = admin_token("admin-1");
        let admin2 = admin_token("admin-2");
        let (status, started) =
            call_llm(&app, Method::POST, "/api/llm/oauth/anthropic/start", Some(&admin1), None).await;
        assert_eq!(status, StatusCode::OK);
        let flow_id = started["flowId"].as_str().unwrap().to_string();
        let channel = started["channel"].as_str().unwrap().to_string();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        hub.subscribe(1, &channel, None, &tx);
        let frames = drain_rx(&mut rx);
        let prompt = frames
            .iter()
            .find_map(|frame| (frame["data"]["type"] == "prompt_request").then_some(frame["data"].clone()))
            .expect("prompt_request");
        let prompt_token = prompt["token"].as_str().unwrap().to_string();
        assert_eq!(prompt["message"], "Account identifier");

        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin2),
            Some(json!({"token": prompt_token, "value": "alice"})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin1),
            Some(json!({"token": "wrong-token", "value": "alice"})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin1),
            Some(json!({"token": prompt_token, "value": "bob"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // Failed adapter submit publishes an error and terminates the flow.
        assert_eq!(oauth.pending_flow_count(), 0);
        let frames = drain_rx(&mut rx);
        assert!(frames.iter().any(|frame| frame["data"]["type"] == "error"));

        // Second flow to exercise select validation, single-use token and success.
        let (_, started) =
            call_llm(&app, Method::POST, "/api/llm/oauth/anthropic/start", Some(&admin1), None).await;
        let flow_id = started["flowId"].as_str().unwrap().to_string();
        let channel = started["channel"].as_str().unwrap().to_string();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        hub.subscribe(2, &channel, None, &tx);
        let frames = drain_rx(&mut rx);
        let prompt_token = frames
            .iter()
            .find_map(|frame| (frame["data"]["type"] == "prompt_request").then_some(frame["data"]["token"].as_str().unwrap().to_string()))
            .unwrap();
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin1),
            Some(json!({"token": prompt_token, "value": "alice"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let frames = drain_rx(&mut rx);
        let select = frames
            .iter()
            .find_map(|frame| (frame["data"]["type"] == "select_request").then_some(frame["data"].clone()))
            .expect("select_request");
        let select_token = select["token"].as_str().unwrap().to_string();
        assert_eq!(select["options"].as_array().unwrap().len(), 2);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin1),
            Some(json!({"token": select_token, "value": "nope"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin1),
            Some(json!({"token": select_token, "value": "b"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let frames = drain_rx(&mut rx);
        let success = frames
            .iter()
            .find_map(|frame| (frame["data"]["type"] == "success").then_some(frame["data"].clone()))
            .expect("success");
        assert_eq!(success["accountLabel"], "alice@example.com");
        let all = frames.iter().map(|f| f.to_string()).collect::<Vec<_>>().join("\n");
        assert!(!all.contains("prompt-access-secret"));
        assert!(!all.contains("prompt-refresh-secret"));
        let provider = crate::llm::get_provider_row(&pool, "anthropic").await.unwrap().unwrap();
        assert_eq!(provider.auth_type, AUTH_TYPE_OAUTH);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin1),
            Some(json!({"token": select_token, "value": "b"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // New flow for same admin/provider cancels the old; another admin is isolated.
        let (_, first) =
            call_llm(&app, Method::POST, "/api/llm/oauth/anthropic/start", Some(&admin1), None).await;
        let first_id = first["flowId"].as_str().unwrap().to_string();
        let (_, second) =
            call_llm(&app, Method::POST, "/api/llm/oauth/anthropic/start", Some(&admin1), None).await;
        let second_id = second["flowId"].as_str().unwrap().to_string();
        assert_ne!(first_id, second_id);
        assert_eq!(oauth.pending_flow_count(), 1);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{first_id}/cancel"),
            Some(&admin1),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) =
            call_llm(&app, Method::POST, "/api/llm/oauth/anthropic/start", Some(&admin2), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(oauth.pending_flow_count(), 2);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{second_id}/cancel"),
            Some(&admin1),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(oauth.pending_flow_count(), 1);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{second_id}/cancel"),
            Some(&admin1),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn flow_ttl_and_cancel_publish_cancelled_and_cleanup() {
        let pool = test_pool().await;
        let hub = Arc::new(StreamHub::new());
        let oauth = Arc::new(
            OAuthFlowState::with_adapters(
                pool.clone(),
                hub.clone(),
                vec![Arc::new(PromptSelectAdapter) as Arc<dyn ProviderOAuthAdapter>],
            )
            .with_flow_ttl(Duration::from_millis(80)),
        );
        let started = oauth.start_flow("anthropic", "admin-1").await.unwrap();
        assert_eq!(oauth.pending_flow_count(), 1);
        tokio::time::sleep(Duration::from_millis(180)).await;
        assert_eq!(oauth.pending_flow_count(), 0);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        hub.subscribe(1, &started.channel, None, &tx);
        let frames = drain_rx(&mut rx);
        assert!(frames.iter().any(|frame| frame["data"]["type"] == "cancelled"));
        let app = Router::new().nest(
            "/api/llm",
            crate::llm::router().with_state(crate::llm::LlmState::new(pool.clone(), oauth.clone())),
        );
        let admin = admin_token("admin-1");
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{}/cancel", started.flow_id),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Explicit cancel stops the flow and rejects later replies.
        let cancel_oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            hub.clone(),
            vec![Arc::new(PromptSelectAdapter) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let started = cancel_oauth.start_flow("anthropic", "admin-1").await.unwrap();
        let app = Router::new().nest(
            "/api/llm",
            crate::llm::router().with_state(crate::llm::LlmState::new(pool.clone(), cancel_oauth.clone())),
        );
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{}/cancel", started.flow_id),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cancel_oauth.pending_flow_count(), 0);
        let (status, _) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{}/reply", started.flow_id),
            Some(&admin),
            Some(json!({"value": "alice"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    async fn setup_oauth_provider(
        pool: &DbPool,
        provider_name: &str,
        access: &str,
        refresh: Option<&str>,
        expires_at: Option<i64>,
    ) -> LlmProviderRow {
        let provider = crate::llm::create_provider(
            pool,
            provider_create(provider_name, "https://api.anthropic.com", "anthropic-messages", None),
            "admin",
        )
        .await
        .unwrap();
        let mut credential = json!({
            "type": "oauth",
            "provider": "anthropic",
            "access_token": access,
        });
        if let Some(refresh) = refresh {
            credential["refresh_token"] = json!(refresh);
        }
        save_provider_oauth_credential(pool, &provider.id, &credential, expires_at, Some("acct"))
            .await
            .unwrap();
        crate::llm::get_provider_row(pool, &provider.id).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn logged_out_oauth_provider_requires_reauth_at_runtime_and_exposes_auth_methods() {
        let pool = test_pool().await;
        let provider = crate::llm::ensure_provider_for_oauth_login(&pool, "anthropic")
            .await
            .unwrap();
        let model = crate::llm::create_model(&pool, &provider.id, model_create("claude-reauth"), "admin")
            .await
            .unwrap();
        save_provider_oauth_credential(
            &pool,
            &provider.id,
            &json!({"type": "oauth", "provider": "anthropic", "access_token": "reauth-token"}),
            None,
            Some("acct"),
        )
        .await
        .unwrap();
        let providers = crate::llm::list_providers(&pool, true).await.unwrap();
        let view = providers.iter().find(|item| item.id == provider.id).unwrap();
        let serialized = serde_json::to_value(view).unwrap();
        assert_eq!(serialized["authMethods"], json!(["apiKey", "oauth"]));
        assert_eq!(serialized["auth_type"], "oauth");
        assert!(!serialized.to_string().contains("reauth-token"));

        assert!(crate::llm::delete_provider_oauth_credential(&pool, &provider.id)
            .await
            .unwrap());
        let error = crate::llm::resolve_model_choice(&pool, Some(&model.id))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.to_lowercase().contains("authentication"), "{error}");
        assert!(!error.contains("reauth-token"));
        let providers = crate::llm::list_providers(&pool, true).await.unwrap();
        let view = providers.iter().find(|item| item.id == provider.id).unwrap();
        assert_eq!(view.auth_type, crate::llm::AUTH_TYPE_NONE);
        assert!(view.auth_methods.contains(&"oauth"));
    }

    #[tokio::test]
    async fn refresh_single_flight_success_and_expiry_threshold() {
        let pool = test_pool().await;
        let server = MockServer::spawn(vec![
            MockReply::json(
                200,
                json!({
                    "access_token": "refreshed-access-secret",
                    "refresh_token": "refreshed-refresh-secret",
                    "expires_in": 3600,
                }),
            )
            .delayed(Duration::from_millis(120)),
            MockReply::json(
                200,
                json!({
                    "access_token": "second-refresh-access",
                    "refresh_token": "second-refresh-token",
                    "expires_in": 3600,
                }),
            ),
        ])
        .await;
        let hub = Arc::new(StreamHub::new());
        let adapter = AnthropicAdapter::with_endpoints(
            format!("{}/authorize", server.base),
            format!("{}/token", server.base),
            "http://localhost/callback",
        );
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            hub,
            vec![Arc::new(adapter) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let provider = setup_oauth_provider(
            &pool,
            "Anthropic",
            "initial-access-secret",
            Some("initial-refresh-secret"),
            Some(now_ms() + 60_000),
        )
        .await;
        let version_before = provider.auth_version;

        let mut handles = Vec::new();
        for _ in 0..8 {
            let pool = pool.clone();
            let oauth = oauth.clone();
            let provider_id = provider.id.clone();
            handles.push(tokio::spawn(async move {
                crate::llm::resolve_provider_auth(&pool, &provider_id, Some(&oauth)).await
            }));
        }
        for handle in handles {
            let resolved = handle.await.unwrap().unwrap();
            assert_eq!(resolved.auth_type, AUTH_TYPE_OAUTH);
            assert_eq!(resolved.access_token.as_deref(), Some("refreshed-access-secret"));
            assert!(resolved.oauth);
            assert_eq!(resolved.account_label.as_deref(), Some("acct"));
            assert_eq!(
                resolved.headers.get("Authorization").map(String::as_str),
                Some("Bearer refreshed-access-secret")
            );
            assert!(resolved.headers.get("anthropic-beta").unwrap().contains("oauth"));
        }
        assert_eq!(server.request_count(), 1, "concurrent refresh must single-flight");
        let row = crate::llm::get_provider_row(&pool, &provider.id).await.unwrap().unwrap();
        assert_eq!(row.auth_version, version_before + 1);
        let record = read_provider_oauth_credential(&pool, &provider.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            credential_access_token(&record.credential).as_deref(),
            Some("refreshed-access-secret")
        );
        assert_eq!(record.status, "connected");
        let ciphertext: String = sqlx::query_scalar(
            "SELECT credential_ciphertext FROM llm_provider_oauth WHERE provider_id = ?",
        )
        .bind(&provider.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let serialized = serde_json::to_string(&crate::llm::list_providers(&pool, true).await.unwrap()).unwrap();
        for secret in [
            "initial-access-secret",
            "initial-refresh-secret",
            "refreshed-access-secret",
            "refreshed-refresh-secret",
            &ciphertext,
        ] {
            assert!(!serialized.contains(secret));
        }

        // 6 minutes out is outside the 5 minute refresh window: no refresh.
        let provider2 = setup_oauth_provider(
            &pool,
            "Anthropic Threshold",
            "threshold-access",
            Some("threshold-refresh"),
            Some(now_ms() + 6 * 60 * 1000),
        )
        .await;
        let hits_before = server.request_count();
        let resolved =
            crate::llm::resolve_provider_auth(&pool, &provider2.id, Some(&oauth)).await.unwrap();
        assert_eq!(resolved.access_token.as_deref(), Some("threshold-access"));
        assert_eq!(server.request_count(), hits_before);

        // Move inside the 5 minute window: refresh happens once.
        sqlx::query("UPDATE llm_provider_oauth SET expires_at = ? WHERE provider_id = ?")
            .bind(now_ms() + 2 * 60 * 1000)
            .bind(&provider2.id)
            .execute(&pool)
            .await
            .unwrap();
        let resolved =
            crate::llm::resolve_provider_auth(&pool, &provider2.id, Some(&oauth)).await.unwrap();
        assert_eq!(resolved.access_token.as_deref(), Some("second-refresh-access"));
        assert_eq!(server.request_count(), hits_before + 1);
    }

    #[tokio::test]
    async fn refresh_failure_marks_error_requires_login_and_redacts_secrets() {
        let pool = test_pool().await;
        let server = MockServer::spawn(vec![
            MockReply::json(
                401,
                json!({
                    "error": "invalid_grant",
                    "error_description": "refresh secret initial-refresh-secret access initial-access-secret",
                }),
            )
            .delayed(Duration::from_millis(40)),
        ])
        .await;
        let hub = Arc::new(StreamHub::new());
        let adapter = AnthropicAdapter::with_endpoints(
            format!("{}/authorize", server.base),
            format!("{}/token", server.base),
            "http://localhost/callback",
        );
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            hub,
            vec![Arc::new(adapter) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let provider = setup_oauth_provider(
            &pool,
            "Anthropic",
            "initial-access-secret",
            Some("initial-refresh-secret"),
            Some(now_ms() + 60_000),
        )
        .await;

        let mut handles = Vec::new();
        for _ in 0..2 {
            let pool = pool.clone();
            let oauth = oauth.clone();
            let provider_id = provider.id.clone();
            handles.push(tokio::spawn(async move {
                crate::llm::resolve_provider_auth(&pool, &provider_id, Some(&oauth)).await
            }));
        }
        for handle in handles {
            let error = handle.await.unwrap().unwrap_err();
            assert!(
                error.0.contains("login required") || error.0.contains("requires login"),
                "{}",
                error.0
            );
            assert!(!error.0.contains("initial-refresh-secret"));
            assert!(!error.0.contains("initial-access-secret"));
        }
        assert_eq!(server.request_count(), 1);
        let record = read_provider_oauth_credential(&pool, &provider.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.status, "error");
        let last_error = record.last_error.unwrap();
        assert!(last_error.contains("OAuth token refresh failed"));
        assert!(!last_error.contains("initial-refresh-secret"));
        assert!(!last_error.contains("initial-access-secret"));
        let providers = crate::llm::list_providers(&pool, true).await.unwrap();
        let view = providers.iter().find(|p| p.id == provider.id).unwrap();
        assert_eq!(view.oauth_status, "error");
        assert!(view.oauth_connected);

        let error = crate::llm::resolve_provider_auth(&pool, &provider.id, Some(&oauth))
            .await
            .unwrap_err();
        assert!(error.0.contains("requires login") || error.0.contains("login required"));
        assert_eq!(server.request_count(), 1);

        // Expired credential without a refresh token must fail without network.
        let expired = setup_oauth_provider(
            &pool,
            "Anthropic Expired",
            "expired-access-secret",
            None,
            Some(now_ms() - 1_000),
        )
        .await;
        let error = crate::llm::resolve_provider_auth(&pool, &expired.id, Some(&oauth))
            .await
            .unwrap_err();
        assert!(error.0.contains("expired") || error.0.contains("login required"));
        assert!(!error.0.contains("expired-access-secret"));
        assert_eq!(server.request_count(), 1);
    }

    #[tokio::test]
    async fn discovery_and_tests_reuse_oauth_credentials_headers_and_base_url() {
        let pool = test_pool().await;
        let upstream = MockServer::spawn(vec![
            MockReply::json(200, json!({"data": [{"id": "claude-discovered"}]})),
            MockReply::json(200, json!({"data": [{"id": "claude-discovered"}]})),
            MockReply::json(200, json!({"data": [{"id": "claude-discovered"}]})),
            MockReply::json(
                200,
                json!({"id": "msg_1", "type": "message", "content": [{"type": "text", "text": "ok"}]}),
            ),
        ])
        .await;
        let hub = Arc::new(StreamHub::new());
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            hub,
            vec![Arc::new(StaticAuthAdapter {
                base_override: upstream.base.clone(),
            }) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let provider = setup_oauth_provider(&pool, "Anthropic", "oauth-access-secret", None, None).await;
        let model =
            crate::llm::create_model(&pool, &provider.id, model_create("claude-test"), "admin")
                .await
                .unwrap();
        let app = Router::new().nest(
            "/api/llm",
            crate::llm::router().with_state(crate::llm::LlmState::new(pool.clone(), oauth.clone())),
        );
        let admin = admin_token("admin-1");

        let (status, body) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/providers/{}/test", provider.id),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["ok"], true);
        assert_eq!(body["model_count"], 1);
        assert!(!body.to_string().contains("oauth-access-secret"));

        let (status, body) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/providers/{}/discover", provider.id),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["models"][0]["model_id"], "claude-discovered");
        assert!(!body.to_string().contains("oauth-access-secret"));

        let (status, body) = call_llm(
            &app,
            Method::POST,
            "/api/llm/providers/discover",
            Some(&admin),
            Some(json!({
                "baseUrl": "https://api.anthropic.com",
                "api": "anthropic-messages",
                "providerId": provider.id,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["models"][0]["model_id"], "claude-discovered");
        assert!(!body.to_string().contains("oauth-access-secret"));

        let (status, body) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/models/{}/test", model.id),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["ok"], true);
        assert!(!body.to_string().contains("oauth-access-secret"));

        let requests = upstream.requests();
        assert_eq!(requests.len(), 4);
        for request in &requests[..3] {
            assert_eq!(request.path, "/v1/models");
            assert_eq!(
                request.headers.get("authorization").map(String::as_str),
                Some("Bearer oauth-access-secret")
            );
            assert_eq!(request.headers.get("x-oauth-test").map(String::as_str), Some("yes"));
        }
        assert_eq!(requests[3].path, "/v1/messages");
        assert_eq!(
            requests[3].headers.get("authorization").map(String::as_str),
            Some("Bearer oauth-access-secret")
        );
        assert_eq!(requests[3].headers.get("x-oauth-test").map(String::as_str), Some("yes"));
        let providers = crate::llm::list_providers(&pool, true).await.unwrap();
        let serialized = serde_json::to_string(&providers).unwrap();
        assert!(!serialized.contains("oauth-access-secret"));
    }

    #[tokio::test]
    async fn oauth_logout_route_clears_credentials_keeps_models_and_invalidates() {
        let pool = test_pool().await;
        let provider =
            setup_oauth_provider(&pool, "Anthropic", "logout-access-secret", Some("logout-refresh-secret"), None)
                .await;
        crate::llm::create_model(&pool, &provider.id, model_create("claude-test"), "admin")
            .await
            .unwrap();
        crate::llm::record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();
        let revision = crate::llm::llm_cache_revision();
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            Arc::new(StreamHub::new()),
            vec![Arc::new(PromptSelectAdapter) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let app = Router::new().nest(
            "/api/llm",
            crate::llm::router().with_state(crate::llm::LlmState::new(pool.clone(), oauth)),
        );
        let admin = admin_token("admin-1");
        let user = user_token("user-1");
        let uri = format!("/api/llm/providers/{}/oauth", provider.id);

        let (status, _) = call_llm(&app, Method::DELETE, &uri, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call_llm(&app, Method::DELETE, &uri, Some(&user), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call_llm(
            &app,
            Method::DELETE,
            "/api/llm/providers/missing-provider/oauth",
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, body) = call_llm(&app, Method::DELETE, &uri, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["auth_type"], crate::llm::AUTH_TYPE_NONE);
        assert_eq!(body["oauth_connected"], false);
        assert_eq!(body["api_key_set"], false);
        assert_eq!(body["models"].as_array().unwrap().len(), 1);
        assert!(body["auth_version"].is_null() || body.get("auth_version").is_none());
        let serialized = body.to_string();
        assert!(!serialized.contains("logout-access-secret"));
        assert!(!serialized.contains("logout-refresh-secret"));
        let row = crate::llm::get_provider_row(&pool, &provider.id).await.unwrap().unwrap();
        assert_eq!(row.auth_type, crate::llm::AUTH_TYPE_NONE);
        assert!(row.auth_version > provider.auth_version);
        assert!(crate::llm::read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
        assert!(crate::llm::llm_cache_revision() > revision);
        let oauth_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_provider_oauth WHERE provider_id = ?")
                .bind(&provider.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(oauth_count, 0);
        let model_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_models WHERE provider_id = ?")
                .bind(&provider.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(model_count, 1);
        let error = crate::llm::resolve_provider_auth(&pool, &provider.id, None)
            .await
            .unwrap();
        assert_eq!(error.auth_type, crate::llm::AUTH_TYPE_NONE);
    }

    type TestWs = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    async fn ws_connect(addr: std::net::SocketAddr, token: Option<&str>) -> TestWs {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let url = format!("ws://{addr}/stream");
        let mut request = url.into_client_request().unwrap();
        if let Some(token) = token {
            request.headers_mut().insert(
                "authorization",
                format!("Bearer {token}").parse().unwrap(),
            );
        }
        let (ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        ws
    }

    async fn ws_send(ws: &mut TestWs, value: Value) {
        use futures::SinkExt;
        use tokio_tungstenite::tungstenite::Message;
        ws.send(Message::Text(value.to_string().into()))
            .await
            .unwrap();
    }

    async fn ws_read(ws: &mut TestWs, timeout: Duration) -> Value {
        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        loop {
            let message = tokio::time::timeout(timeout, ws.next())
                .await
                .expect("timed out waiting for ws frame")
                .expect("ws closed")
                .expect("ws error");
            match message {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Close(_) => panic!("ws closed"),
                _ => continue,
            }
        }
    }

    async fn ws_read_ready(ws: &mut TestWs) {
        let frame = ws_read(ws, Duration::from_secs(2)).await;
        assert_eq!(frame["op"], "ready");
    }

    async fn ws_subscribe_expect_err(
        ws: &mut TestWs,
        channel: &str,
        expected_code: &str,
    ) {
        ws_send(ws, json!({"op": "sub", "id": 1, "channel": channel})).await;
        let frame = ws_read(ws, Duration::from_secs(2)).await;
        assert_eq!(frame["op"], "sub_err", "{frame}");
        assert_eq!(frame["code"], expected_code, "{frame}");
    }

    #[tokio::test]
    async fn stream_auth_channel_requires_owner_admin_replays_initial_and_cleans_up_on_disconnect() {
        use axum::routing::get;

        let pool = test_pool().await;
        let temp = tempfile::tempdir().unwrap();
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry =
            crate::agent_runtime::AgentRegistry::new(config.clone(), pool.clone(), Vec::new());
        let mut chat = crate::chat_api::ChatApiState::new(pool.clone(), config, registry);
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            chat.hub.clone(),
            vec![Arc::new(PromptSelectAdapter) as Arc<dyn ProviderOAuthAdapter>],
        ));
        chat.oauth = oauth.clone();
        let app = Router::new().route(
            "/stream",
            get(crate::stream::handler).with_state(chat.clone()),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let started = oauth.start_flow("anthropic", "admin-1").await.unwrap();
        // Remove the channel before any subscriber arrives: the subscription
        // path must re-create the initial snapshot from the flow service.
        chat.hub.cleanup_idle(Duration::ZERO);
        assert_eq!(chat.hub.debug_snapshot()["channelCount"], 0);

        // Anonymous, regular user, and another admin are rejected without events.
        let mut anonymous = ws_connect(addr, None).await;
        ws_read_ready(&mut anonymous).await;
        ws_subscribe_expect_err(&mut anonymous, &started.channel, "unauthorized").await;

        let user = user_token("user-1");
        let mut regular = ws_connect(addr, Some(&user)).await;
        ws_read_ready(&mut regular).await;
        ws_subscribe_expect_err(&mut regular, &started.channel, "unauthorized").await;

        let other_admin = admin_token("admin-2");
        let mut other = ws_connect(addr, Some(&other_admin)).await;
        ws_read_ready(&mut other).await;
        ws_subscribe_expect_err(&mut other, &started.channel, "forbidden").await;

        // Normal stream subscription still works without JWT.
        let mut normal = ws_connect(addr, None).await;
        ws_read_ready(&mut normal).await;
        ws_send(
            &mut normal,
            json!({"op": "sub", "id": 2, "channel": "sessions:status"}),
        )
        .await;
        let mut got_sub_ok = false;
        for _ in 0..4 {
            let frame = ws_read(&mut normal, Duration::from_secs(2)).await;
            if frame["op"] == "sub_ok" && frame["channel"] == "sessions:status" {
                got_sub_ok = true;
                break;
            }
            if frame["op"] == "sub_err" {
                panic!("normal subscription rejected: {frame}");
            }
        }
        assert!(got_sub_ok);

        // Flow owner admin receives sub_ok and the replayed initial event.
        let admin = admin_token("admin-1");
        let mut owner = ws_connect(addr, Some(&admin)).await;
        ws_read_ready(&mut owner).await;
        ws_send(
            &mut owner,
            json!({"op": "sub", "id": 3, "channel": started.channel}),
        )
        .await;
        let mut frames = Vec::new();
        for _ in 0..5 {
            let frame = ws_read(&mut owner, Duration::from_secs(2)).await;
            frames.push(frame.clone());
            if frame["op"] == "sub_ok" {
                break;
            }
            if frame["op"] == "sub_err" {
                panic!("owner subscription rejected: {frame}");
            }
        }
        assert!(frames
            .iter()
            .any(|f| f["op"] == "sub_ok" && f["channel"] == started.channel));
        let initial = frames
            .iter()
            .find_map(|f| (f["op"] == "ev" && f["data"]["type"] == "prompt_request").then_some(f.clone()))
            .expect("initial prompt event replayed");
        let serialized = serde_json::to_string(&initial).unwrap();
        assert!(!serialized.contains("prompt-access-secret"));
        assert!(!serialized.contains("prompt-refresh-secret"));
        assert!(initial["data"]["token"].is_string());

        // Closing the owner connection cancels the pending flow.
        let _ = owner.close(None).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(oauth.pending_flow_count(), 0);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        chat.hub.subscribe(999, &started.channel, None, &tx);
        let frames = drain_rx(&mut rx);
        assert!(frames.iter().any(|f| f["data"]["type"] == "cancelled"));

        // Ensure no flow event contains credential material.
        for frame in frames {
            let text = frame.to_string();
            assert!(!text.contains("prompt-access-secret"));
            assert!(!text.contains("prompt-refresh-secret"));
        }
    }

    struct DeviceServiceAdapter {
        counter: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl ProviderOAuthAdapter for DeviceServiceAdapter {
        fn provider_id(&self) -> &'static str {
            "anthropic"
        }
        fn api(&self) -> &'static str {
            "anthropic-messages"
        }
        async fn start(&self) -> Result<OAuthStep, OAuthError> {
            Ok(OAuthStep::DeviceCode {
                user_code: "DEV-1234".into(),
                verification_uri: "https://example.test/device".into(),
                interval_seconds: 1,
                expires_in_seconds: 120,
                state: json!({"device_code": "device-secret"}),
            })
        }
        async fn poll_device(&self, _state: &Value) -> Result<DevicePollOutcome, OAuthError> {
            let count = self.counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if count == 0 {
                return Ok(DevicePollOutcome::Pending);
            }
            Ok(DevicePollOutcome::Complete(OAuthTokens {
                access_token: "device-access-secret".into(),
                refresh_token: Some("device-refresh-secret".into()),
                expires_in_seconds: Some(3600),
                expires_at_ms: None,
                account_label: None,
                extra: Map::new(),
            }))
        }
        fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
            generic_bearer_auth(&credential_access_token(credential).unwrap_or_default())
        }
    }

    #[tokio::test]
    async fn device_flow_service_publishes_initial_event_polls_and_saves() {
        let pool = test_pool().await;
        let hub = Arc::new(StreamHub::new());
        let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            hub.clone(),
            vec![Arc::new(DeviceServiceAdapter {
                counter: counter.clone(),
            }) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let started = oauth.start_flow("anthropic", "admin-1").await.unwrap();
        // Initial device_code event is already in the channel snapshot.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        hub.subscribe(1, &started.channel, None, &tx);
        let frames = drain_rx(&mut rx);
        let device = frames
            .iter()
            .find_map(|f| (f["data"]["type"] == "device_code").then_some(f["data"].clone()))
            .expect("device_code event");
        assert_eq!(device["userCode"], "DEV-1234");
        assert_eq!(device["verificationUri"], "https://example.test/device");
        assert!(!device.to_string().contains("device-secret"));
        assert_eq!(oauth.pending_flow_count(), 1);
        // Poll happens at 1s boundaries; wait for pending + complete + save.
        for _ in 0..30 {
            if oauth.pending_flow_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(oauth.pending_flow_count(), 0);
        assert!(counter.load(std::sync::atomic::Ordering::SeqCst) >= 2);
        let frames = drain_rx(&mut rx);
        let success = frames
            .iter()
            .find_map(|f| (f["data"]["type"] == "success").then_some(f["data"].clone()))
            .expect("success event");
        assert_eq!(success["providerId"], "anthropic");
        assert_eq!(success["authMethod"], "oauth");
        let events = frames.iter().map(|f| f.to_string()).collect::<Vec<_>>().join("\n");
        assert!(!events.contains("device-access-secret"));
        assert!(!events.contains("device-refresh-secret"));
        let provider = crate::llm::get_provider_row(&pool, "anthropic")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(provider.auth_type, AUTH_TYPE_OAUTH);
        let record = read_provider_oauth_credential(&pool, "anthropic")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            credential_access_token(&record.credential).as_deref(),
            Some("device-access-secret")
        );
    }

    #[tokio::test]
    async fn adapter_http_errors_are_bounded_and_redacted() {
        let huge = "x".repeat(MAX_OAUTH_RESPONSE_BYTES + 1024);
        let server = MockServer::spawn(vec![
            MockReply::text(200, &huge),
            MockReply::json(
                200,
                json!({
                    "access_token": "never-returned",
                    "refresh_token": "hidden-refresh",
                    "expires_in": 3600,
                }),
            )
            .delayed(Duration::from_millis(300)),
        ])
        .await;
        let adapter = AnthropicAdapter::with_endpoints(
            format!("{}/authorize", server.base),
            format!("{}/token", server.base),
            "http://localhost/callback",
        );
        let error = adapter
            .refresh(&json!({"refresh_token": "hidden-refresh"}))
            .await
            .unwrap_err();
        assert!(error.message.contains("too large"), "{}", error.message);
        assert!(!error.message.contains("hidden-refresh"));

        let fast = adapter.with_timeout(Duration::from_millis(50));
        let error = fast
            .refresh(&json!({"refresh_token": "hidden-refresh"}))
            .await
            .unwrap_err();
        assert!(error.message.contains("timed out"), "{}", error.message);
        assert!(!error.message.contains("hidden-refresh"));
        assert!(!error.message.contains("never-returned"));
    }

    #[tokio::test]
    async fn api_key_switch_clears_oauth_credentials_and_invalidates_cache() {
        let pool = test_pool().await;
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            Arc::new(StreamHub::new()),
            vec![Arc::new(PromptSelectAdapter) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let provider =
            setup_oauth_provider(&pool, "Anthropic", "switch-access-secret", Some("switch-refresh-secret"), None)
                .await;
        crate::llm::record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();
        let revision = crate::llm::llm_cache_revision();
        let app = Router::new().nest(
            "/api/llm",
            crate::llm::router().with_state(crate::llm::LlmState::new(pool.clone(), oauth)),
        );
        let admin = admin_token("admin-1");
        let (status, body) = call_llm(
            &app,
            Method::PATCH,
            &format!("/api/llm/providers/{}", provider.id),
            Some(&admin),
            Some(json!({"api_key": "replacement-api-key-secret"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["auth_type"], "api_key");
        assert_eq!(body["oauth_connected"], false);
        assert_eq!(body["api_key_set"], true);
        let serialized = body.to_string();
        assert!(!serialized.contains("switch-access-secret"));
        assert!(!serialized.contains("switch-refresh-secret"));
        assert!(!serialized.contains("replacement-api-key-secret"));
        let oauth_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_provider_oauth WHERE provider_id = ?")
                .bind(&provider.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(oauth_count, 0);
        assert!(crate::llm::read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
        assert!(crate::llm::llm_cache_revision() > revision);
    }

    #[tokio::test]
    async fn oauth_login_connect_discovery_test_inference_and_refresh_failure_flow() {
        let pool = test_pool().await;
        let upstream = MockServer::spawn(vec![
            MockReply::json(200, json!({"data": [{"id": "claude-discovered"}]})),
            MockReply::json(200, json!({"data": [{"id": "claude-discovered"}]})),
            MockReply::json(
                200,
                json!({"id": "msg_1", "type": "message", "content": [{"type": "text", "text": "ok"}]}),
            ),
            MockReply::json(400, json!({"error": "mock stops inference after capture"})),
        ])
        .await;
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            Arc::new(StreamHub::new()),
            vec![Arc::new(FlowStaticAuthAdapter {
                base_override: upstream.base.clone(),
            }) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let app = Router::new().nest(
            "/api/llm",
            crate::llm::router().with_state(crate::llm::LlmState::new(pool.clone(), oauth.clone())),
        );
        let admin = admin_token("admin-1");

        let (status, started) = call_llm(
            &app,
            Method::POST,
            "/api/llm/oauth/anthropic/start",
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{started}");
        let flow_id = started["flowId"].as_str().unwrap().to_string();
        let initial = oauth.initial_event(&flow_id).unwrap();
        let reply_token = initial["token"].as_str().unwrap().to_string();
        let (status, body) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin),
            Some(json!({"token": reply_token, "value": "integration-code"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            upstream.request_count(),
            0,
            "OAuth login must not block on upstream model discovery"
        );
        let provider = crate::llm::get_provider_row(&pool, "anthropic")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(provider.auth_type, AUTH_TYPE_OAUTH);
        assert_eq!(provider.api_key, None);
        // Point the provider at the mock upstream, like a configured custom
        // endpoint or regional gateway. The OAuth adapter still supplies auth.
        sqlx::query("UPDATE llm_providers SET base_url = ?, headers_json = ? WHERE id = ?")
            .bind(&upstream.base)
            .bind(r#"{"X-OAuth-Test":"yes"}"#)
            .bind(&provider.id)
            .execute(&pool)
            .await
            .unwrap();
        let provider = crate::llm::get_provider_row(&pool, &provider.id)
            .await
            .unwrap()
            .unwrap();

        let preset = crate::llm::provider_presets()
            .into_iter()
            .find(|preset| preset.id == "anthropic")
            .unwrap();
        let connect_body = json!({
            "intent": "recommended",
            "providerId": "anthropic",
            "name": "Anthropic",
            "api": preset.api,
            "baseUrl": preset.base_url,
            "baseline": "catalog",
            "auth": {"method": "oauth"},
            "discover": true,
        });
        let (status, connected) = call_llm(
            &app,
            Method::POST,
            "/api/llm/providers/connect",
            Some(&admin),
            Some(connect_body),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{connected}");
        assert_eq!(connected["provider"]["auth_type"], AUTH_TYPE_OAUTH);
        assert_eq!(connected["provider"]["oauth_connected"], true);
        assert_eq!(connected["provider"]["api_key_set"], false);
        assert!(connected["summary"]["baselineImported"].as_u64().unwrap() > 0);
        assert_eq!(connected["summary"]["discoveredCount"], 1);
        assert!(connected["summary"]["discoveryWarning"].is_null());
        for secret in ["login-access-secret", "login-refresh-secret"] {
            assert!(!connected.to_string().contains(secret));
        }
        let model_row: (String,) = sqlx::query_as(
            "SELECT id FROM llm_models WHERE provider_id = ? AND model_id = 'claude-discovered'",
        )
        .bind(&provider.id)
        .fetch_one(&pool)
        .await
        .unwrap();

        let (status, provider_test) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/providers/{}/test", provider.id),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{provider_test}");
        assert_eq!(provider_test["ok"], true);
        assert!(!provider_test.to_string().contains("login-access-secret"));

        let (status, model_test) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/models/{}/test", model_row.0),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{model_test}");
        assert_eq!(model_test["ok"], true);
        assert!(!model_test.to_string().contains("login-access-secret"));

        let selection = crate::llm::resolve_model_choice(&pool, Some(&model_row.0))
            .await
            .unwrap();
        assert!(selection.model.is_oauth());
        assert_eq!(selection.model.auth_type, AUTH_TYPE_OAUTH);
        assert!(selection.model.oauth_access_token().is_some());
        assert!(!selection.model.fingerprint.contains("login-access-secret"));
        let config = selection.model.to_quickpi_config();
        assert!(config.is_oauth);
        assert_eq!(config.base_url, upstream.base);
        assert_eq!(config.api_key, None);
        assert_eq!(config.auth_provider.as_deref(), Some("anthropic"));
        assert_eq!(
            config.headers.get("Authorization").map(String::as_str),
            Some("Bearer login-access-secret")
        );
        let (quick_model, providers) = config.build().unwrap();
        let stream = providers[0]
            .stream_simple(
                &quick_model,
                &quickpi_ai::types::Context::new(vec![
                    quickpi_ai::types::Message::User(
                        quickpi_ai::types::UserMessage::new("hello", 1),
                    ),
                ]),
                &quickpi_ai::provider::SimpleStreamOptions::default(),
            )
            .await;
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            stream.result(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            result.stop_reason,
            quickpi_ai::types::StopReason::Error
        );

        let requests = upstream.requests();
        assert_eq!(requests.len(), 4);
        for request in &requests {
            assert_eq!(
                request.headers.get("authorization").map(String::as_str),
                Some("Bearer login-access-secret")
            );
            assert_eq!(
                request.headers.get("x-oauth-test").map(String::as_str),
                Some("yes")
            );
            assert!(!request.headers.contains_key("x-api-key"));
        }
        assert!(requests[0].path.ends_with("/v1/models"));
        assert!(requests[1].path.ends_with("/v1/models"));
        assert!(requests[2].path.ends_with("/v1/messages"));
        assert!(requests[3].path.ends_with("/v1/messages"));
        assert_eq!(
            requests[3].headers.get("user-agent").map(String::as_str),
            Some("claude-cli/2.1.0")
        );
        assert_eq!(
            requests[3].headers.get("x-app").map(String::as_str),
            Some("cli")
        );
        assert!(requests[3]
            .headers
            .get("anthropic-beta")
            .unwrap()
            .contains("oauth-2025-04-20"));
        let runtime_body: Value = serde_json::from_str(&requests[3].body).unwrap();
        assert_eq!(
            runtime_body["system"][0]["text"].as_str(),
            Some("You are Claude Code, Anthropic's official CLI for Claude.")
        );

        // Expire the token inside the refresh skew window. The model test route
        // resolves credentials through the injected OAuth state, so its refresh
        // fails without network, marks the provider as needing login, and
        // refuses the request without leaking either token.
        sqlx::query("UPDATE llm_provider_oauth SET expires_at = ? WHERE provider_id = ?")
            .bind(now_ms() + 60_000)
            .bind(&provider.id)
            .execute(&pool)
            .await
            .unwrap();
        let (status, test_after_failure) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/models/{}/test", model_row.0),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let test_text = test_after_failure.to_string();
        assert!(
            test_text.contains("login required") || test_text.contains("requires login"),
            "{test_text}"
        );
        assert!(!test_text.contains("login-access-secret"));
        assert!(!test_text.contains("login-refresh-secret"));

        let error = crate::llm::resolve_model_choice(&pool, Some(&model_row.0))
            .await
            .unwrap_err();
        let error_text = error.to_string();
        assert!(
            error_text.contains("login required") || error_text.contains("requires login"),
            "{error_text}"
        );
        assert!(!error_text.contains("login-access-secret"));
        assert!(!error_text.contains("login-refresh-secret"));

        let providers = crate::llm::list_providers(&pool, true).await.unwrap();
        let view = providers.iter().find(|view| view.id == provider.id).unwrap();
        assert_eq!(view.oauth_status, "error");
        let serialized = serde_json::to_string(&providers).unwrap();
        assert!(!serialized.contains("login-access-secret"));
        assert!(!serialized.contains("login-refresh-secret"));
        assert_eq!(upstream.request_count(), 4);
    }

    #[tokio::test]
    async fn oauth_login_logout_and_api_key_switch_invalidate_stale_refresh() {
        let pool = test_pool().await;
        let upstream = MockServer::spawn(vec![
            MockReply::json(200, json!({"data": [{"id": "model-a"}]})),
            MockReply::json(200, json!({"data": [{"id": "model-b"}]})),
            MockReply::json(200, json!({"data": [{"id": "model-c"}]})),
        ])
        .await;
        let provider = crate::llm::create_provider(
            &pool,
            provider_create("Anthropic", &upstream.base, "anthropic-messages", Some("old-key")),
            "admin",
        )
        .await
        .unwrap();
        let base_model = crate::llm::create_model(&pool, &provider.id, model_create("base-model"), "admin")
            .await
            .unwrap();
        crate::llm::record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            Arc::new(StreamHub::new()),
            vec![Arc::new(FlowStaticAuthAdapter {
                base_override: upstream.base.clone(),
            }) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let app = Router::new().nest(
            "/api/llm",
            crate::llm::router().with_state(crate::llm::LlmState::new(pool.clone(), oauth.clone())),
        );
        let admin = admin_token("admin-1");

        let fresh = crate::llm_refresh::refresh_request(&pool, Some(&provider.id), true, false).await;
        assert_eq!(fresh["skipped"], "fresh");
        assert_eq!(upstream.request_count(), 0);

        let (status, started) = call_llm(
            &app,
            Method::POST,
            "/api/llm/oauth/anthropic/start",
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{started}");
        let flow_id = started["flowId"].as_str().unwrap().to_string();
        let reply_token = oauth.initial_event(&flow_id).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();
        let (status, body) = call_llm(
            &app,
            Method::POST,
            &format!("/api/llm/oauth/{flow_id}/reply"),
            Some(&admin),
            Some(json!({"token": reply_token, "value": "integration-code"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(crate::llm::read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
        assert_eq!(upstream.request_count(), 0);

        let refreshed = crate::llm_refresh::refresh_request(&pool, Some(&provider.id), true, false).await;
        assert_eq!(refreshed["completed"], true, "{refreshed}");
        assert_eq!(refreshed["changed"], true, "{refreshed}");
        assert_eq!(upstream.request_count(), 1);
        let requests = upstream.requests();
        assert_eq!(
            requests[0].headers.get("authorization").map(String::as_str),
            Some("Bearer login-access-secret")
        );
        let model_a: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM llm_models WHERE provider_id = ? AND model_id = 'model-a'",
        )
        .bind(&provider.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(model_a, 1);

        let (status, logout_body) = call_llm(
            &app,
            Method::DELETE,
            &format!("/api/llm/providers/{}/oauth", provider.id),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{logout_body}");
        assert_eq!(logout_body["auth_type"], crate::llm::AUTH_TYPE_NONE);
        let logged_out_model = crate::llm::resolve_model_choice(&pool, Some(&base_model.id))
            .await
            .unwrap()
            .model;
        assert_eq!(logged_out_model.auth_type, crate::llm::AUTH_TYPE_NONE);
        assert_eq!(logged_out_model.api_key, None);
        assert!(
            logged_out_model.to_quickpi_config().build().is_err(),
            "logged-out Anthropic provider must refuse send"
        );
        assert!(crate::llm::read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
        let refreshed = crate::llm_refresh::refresh_request(&pool, Some(&provider.id), true, false).await;
        assert_eq!(refreshed["completed"], true, "{refreshed}");
        assert_eq!(refreshed["changed"], true, "{refreshed}");
        assert_eq!(upstream.request_count(), 2);
        let requests = upstream.requests();
        assert!(requests[1].headers.get("authorization").is_none());
        let model_b: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM llm_models WHERE provider_id = ? AND model_id = 'model-b'",
        )
        .bind(&provider.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(model_b, 1);

        let (status, patch_body) = call_llm(
            &app,
            Method::PATCH,
            &format!("/api/llm/providers/{}", provider.id),
            Some(&admin),
            Some(json!({"api_key": "new-api-key-secret"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{patch_body}");
        assert_eq!(patch_body["auth_type"], "api_key");
        assert!(!patch_body.to_string().contains("new-api-key-secret"));
        assert!(crate::llm::read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
        let refreshed = crate::llm_refresh::refresh_request(&pool, Some(&provider.id), true, false).await;
        assert_eq!(refreshed["completed"], true, "{refreshed}");
        assert_eq!(refreshed["changed"], true, "{refreshed}");
        assert_eq!(upstream.request_count(), 3);
        let requests = upstream.requests();
        assert_eq!(
            requests[2].headers.get("authorization").map(String::as_str),
            Some("Bearer new-api-key-secret")
        );
        let model_c: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM llm_models WHERE provider_id = ? AND model_id = 'model-c'",
        )
        .bind(&provider.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(model_c, 1);
        for secret in [
            "login-access-secret",
            "login-refresh-secret",
            "new-api-key-secret",
        ] {
            assert!(!refreshed.to_string().contains(secret));
            assert!(!logout_body.to_string().contains(secret));
            assert!(!patch_body.to_string().contains(secret));
        }
    }

    #[tokio::test]
    async fn oauth_callback_urls_are_loopback_and_verification_urls_are_trusted() {
        let openrouter = OpenRouterAdapter::new();
        let step = openrouter.start().await.unwrap();
        let url = match step {
            OAuthStep::AuthUrl { url, .. } => url,
            other => panic!("unexpected step: {other:?}"),
        };
        let query = auth_query(&url);
        let callback = reqwest::Url::parse(query.get("callback_url").unwrap()).unwrap();
        assert_eq!(callback.scheme(), "http");
        assert_eq!(callback.host_str(), Some("127.0.0.1"));
        assert!(callback.port().is_some_and(|port| port > 0));
        assert!(callback.path().starts_with("/oauth/callback/"));
        assert!(!query["callback_url"].contains("0.0.0.0"));

        let openai = OpenAiChatGptAdapter::new();
        let step = openai.start().await.unwrap();
        let url = match step {
            OAuthStep::AuthUrl { url, .. } => url,
            other => panic!("unexpected step: {other:?}"),
        };
        let query = auth_query(&url);
        let redirect = reqwest::Url::parse(query.get("redirect_uri").unwrap()).unwrap();
        assert_eq!(redirect.host_str(), Some("127.0.0.1"));
        assert_eq!(redirect.path(), "/auth/callback");

        assert!(trusted_verification_uri("javascript:alert(1)", false).is_none());
        assert!(
            trusted_verification_uri("http://user:pass@example.test/device", false).is_none()
        );
        assert!(trusted_verification_uri("http://insecure.test/device", true).is_none());

        let untrusted = MockServer::spawn(vec![MockReply::json(
            200,
            json!({
                "device_code": "device",
                "user_code": "CODE",
                "verification_uri": "javascript:alert(1)",
                "interval": 1,
                "expires_in": 900,
            }),
        )])
        .await;
        let github = GitHubCopilotAdapter::with_endpoints(
            format!("{}/device", untrusted.base),
            format!("{}/token", untrusted.base),
            format!("{}/copilot", untrusted.base),
            None,
        );
        let error = github.start().await.unwrap_err();
        assert!(error.message.contains("Untrusted verification_uri"), "{}", error.message);

        let untrusted_meta = MockServer::spawn(vec![MockReply::json(
            200,
            json!({
                "device_code": "device",
                "user_code": "CODE",
                "verification_uri": "http://user:pass@example.test/device",
                "interval": 1,
                "expires_in": 900,
            }),
        )])
        .await;
        let meta = MetaAdapter::with_endpoints(
            format!("{}/device", untrusted_meta.base),
            format!("{}/token", untrusted_meta.base),
            format!("{}/mint", untrusted_meta.base),
        );
        let error = meta.start().await.unwrap_err();
        assert!(error.message.contains("Invalid Meta device"), "{}", error.message);
    }
}
