//! Online LLM provider/model registry.
//!
//! This module owns the admin-side CRUD, the user-facing model catalog, and the
//! runtime resolver. LangPower / local inference is intentionally out of scope.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::auth::{decode_jwt, extract_token_from_headers, JwtClaims};
use crate::channels::support::connectors::crypto::{redact_error, SecretStore};
use crate::config::CONFIG;
use crate::database::{gen_prefix_random_id, DbPool};
use crate::llm_oauth::{OAuthFlowError, OAuthReplyRequest};

pub const SUPPORTED_APIS: &[&str] = &[
    "openai-completions",
    "openai-responses",
    "anthropic-messages",
];

pub const AUTH_TYPE_NONE: &str = "none";
pub const AUTH_TYPE_API_KEY: &str = "api_key";
pub const AUTH_TYPE_OAUTH: &str = "oauth";

pub(crate) const OAUTH_STATUS_CONNECTED: &str = "connected";
pub(crate) const OAUTH_STATUS_EXPIRED: &str = "expired";
pub(crate) const OAUTH_STATUS_ERROR: &str = "error";
pub(crate) const OAUTH_STATUS_DISCONNECTED: &str = "disconnected";

const REFRESH_BACKOFF_BASE_MS: i64 = 5 * 60 * 1000;
const REFRESH_BACKOFF_MAX_MS: i64 = 6 * 60 * 60 * 1000;

const PROVIDER_NOT_FOUND: &str = "provider not found";
const MODEL_NOT_FOUND: &str = "model not found";
const ADMIN_REQUIRED: &str = "Admin access required";

type ApiResult<T> = Result<T, (StatusCode, Json<Value>)>;

fn api_error(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "detail": message.into() })))
}

fn internal_error(error: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    tracing::error!("llm api error: {error}");
    api_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
}

fn require_user(headers: &HeaderMap) -> ApiResult<JwtClaims> {
    let token = extract_token_from_headers(headers)
        .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "Not authenticated"))?;
    decode_jwt(&token)
        .filter(|claims| claims.token_type == "access")
        .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "Invalid token"))
}

fn require_admin(headers: &HeaderMap) -> ApiResult<JwtClaims> {
    let claims = require_user(headers)?;
    if claims.role != "admin" {
        return Err(api_error(StatusCode::FORBIDDEN, ADMIN_REQUIRED));
    }
    Ok(claims)
}

fn validate_supported_api(api: &str) -> ApiResult<()> {
    if SUPPORTED_APIS.contains(&api) {
        Ok(())
    } else {
        Err(api_error(
            StatusCode::BAD_REQUEST,
            format!("unsupported api: {api}"),
        ))
    }
}

fn validate_api_value(api: &str) -> Result<String, String> {
    let api = api.trim();
    if api.is_empty() {
        return Err("api is required".to_string());
    }
    if SUPPORTED_APIS.contains(&api) {
        Ok(api.to_string())
    } else {
        Err(format!("unsupported api: {api}"))
    }
}

fn validation_error(message: impl Into<String>) -> (StatusCode, Json<Value>) {
    let message = message.into();
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "validation_error", "detail": message })),
    )
}

fn field_validation_error(field: &str, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    let message = message.into();
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "validation_error",
            "detail": message,
            "field": field,
        })),
    )
}

fn name_conflict_error() -> (StatusCode, Json<Value>) {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "name_conflict",
            "detail": "provider name already exists",
            "field": "name",
        })),
    )
}

fn invalid_url_error(message: &str) -> (StatusCode, Json<Value>) {
    field_validation_error("baseUrl", message)
}

/// Validate and normalize a provider base URL.
///
/// Rules: http/https only, scheme/host lowercased, default ports removed,
/// trailing slashes stripped, path preserved. Whitespace/control characters,
/// userinfo, queries and fragments are rejected.
pub fn normalize_base_url_strict(base_url: &str) -> Result<String, String> {
    if base_url.is_empty() {
        return Err("base_url is required".to_string());
    }
    if base_url.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err("base_url must not contain whitespace or control characters".to_string());
    }
    if base_url.contains('?') || base_url.contains('#') {
        return Err("base_url must not contain a query or fragment".to_string());
    }
    if base_url.contains('\\') {
        return Err("base_url contains invalid characters".to_string());
    }
    let Some((scheme_raw, rest)) = base_url.split_once("://") else {
        return Err("base_url must start with http:// or https://".to_string());
    };
    if scheme_raw.is_empty()
        || !scheme_raw
            .chars()
            .all(|ch| ch.is_ascii_alphabetic() || ch.is_ascii_digit() || ch == '+' || ch == '-' || ch == '.')
    {
        return Err("base_url has an invalid scheme".to_string());
    }
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("base_url must start with http:// or https://".to_string());
    }
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err("base_url host is required".to_string());
    }
    if authority.contains('@') {
        return Err("base_url must not contain userinfo".to_string());
    }
    let (host_raw, port_raw) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some((host, remainder)) = after_bracket.split_once(']') else {
            return Err("base_url has an invalid IPv6 host".to_string());
        };
        if host.is_empty() {
            return Err("base_url host is required".to_string());
        }
        let port = if remainder.is_empty() {
            None
        } else if let Some(port) = remainder.strip_prefix(':') {
            Some(port)
        } else {
            return Err("base_url has an invalid authority".to_string());
        };
        (format!("[{}]", host.to_ascii_lowercase()), port)
    } else {
        let mut parts = authority.split(':');
        let host = parts.next().unwrap_or_default();
        let port = parts.next();
        if parts.next().is_some() {
            return Err("base_url has an invalid authority".to_string());
        }
        if host.is_empty() {
            return Err("base_url host is required".to_string());
        }
        if host.chars().any(|ch| ch.is_ascii_control() || ch.is_whitespace()) {
            return Err("base_url host contains invalid characters".to_string());
        }
        (host.to_lowercase(), port)
    };
    let port = match port_raw {
        Some(raw) => {
            if raw.is_empty() || !raw.chars().all(|ch| ch.is_ascii_digit()) {
                return Err("base_url has an invalid port".to_string());
            }
            let parsed: u32 = raw
                .parse()
                .map_err(|_| "base_url has an invalid port".to_string())?;
            if parsed == 0 || parsed > 65535 {
                return Err("base_url has an invalid port".to_string());
            }
            let default_port = if scheme == "http" { 80 } else { 443 };
            if parsed == default_port {
                None
            } else {
                Some(parsed.to_string())
            }
        }
        None => None,
    };
    let path = path.trim_end_matches('/');
    let mut normalized = format!("{scheme}://{host_raw}");
    if let Some(port) = port {
        normalized.push(':');
        normalized.push_str(&port);
    }
    normalized.push_str(path);
    Ok(normalized)
}

fn validate_base_url_value(base_url: &str) -> Result<String, String> {
    normalize_base_url_strict(base_url)
}

fn validate_base_url(base_url: &str) -> ApiResult<()> {
    validate_base_url_value(base_url)
        .map(|_| ())
        .map_err(|message| field_validation_error("base_url", message))
}

pub(crate) fn normalize_provider_base_url(api: &str, base_url: &str) -> Result<String, String> {
    let mut value = normalize_base_url_strict(base_url)?;
    // Anthropic's provider appends `/v1/messages`; callers usually paste a
    // base URL with `/v1` from other APIs, so strip it here.
    if api == "anthropic-messages" && value.ends_with("/v1") {
        value.truncate(value.len() - 3);
        value = value.trim_end_matches('/').to_string();
    }
    Ok(value)
}

pub(crate) fn url_host(base_url: &str) -> Option<String> {
    let normalized = normalize_base_url_strict(base_url).ok()?;
    let rest = normalized.split_once("://")?.1;
    let authority = rest.split('/').next().unwrap_or_default();
    if let Some(rest) = authority.strip_prefix('[') {
        return rest.split(']').next().map(str::to_string);
    }
    Some(authority.split(':').next().unwrap_or_default().to_string())
}

fn parse_json_object(raw: &str) -> Value {
    serde_json::from_str::<Value>(raw)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Map::new()))
}

fn parse_optional_json(raw: &str) -> Option<Value> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .filter(Value::is_object)
}

fn json_to_string(value: &Option<Value>) -> Option<String> {
    value.as_ref().map(|value| value.to_string())
}

fn normalize_base_url(api: &str, base_url: &str) -> String {
    let mut value = normalize_provider_base_url(api, base_url).unwrap_or_else(|_| {
        base_url.trim().trim_end_matches('/').to_string()
    });
    // Keep the legacy safety net for callers with raw stored values.
    if api == "anthropic-messages" && value.ends_with("/v1") {
        value.truncate(value.len() - 3);
        value = value.trim_end_matches('/').to_string();
    }
    value
}

fn models_endpoint(api: &str, base_url: &str) -> String {
    let base = normalize_base_url(api, base_url);
    if base.ends_with("/models") {
        return base;
    }
    let host = url_host(&base).unwrap_or_default();
    if host.ends_with(".githubcopilot.com") {
        return format!("{base}/models");
    }
    if base.ends_with("/v1") {
        return format!("{base}/models");
    }
    match api {
        "anthropic-messages" => format!("{base}/v1/models"),
        _ => format!("{base}/v1/models"),
    }
}

pub(crate) fn messages_endpoint(api: &str, base_url: &str) -> String {
    let base = normalize_base_url(api, base_url);
    let host = url_host(&base).unwrap_or_default();
    if host.ends_with(".githubcopilot.com") {
        return match api {
            "anthropic-messages" => format!("{base}/v1/messages"),
            "openai-responses" => format!("{base}/responses"),
            _ => format!("{base}/chat/completions"),
        };
    }
    match api {
        "anthropic-messages" => format!("{base}/v1/messages"),
        "openai-responses" => {
            if base.ends_with("/responses") {
                base
            } else if base.ends_with("/v1") {
                format!("{base}/responses")
            } else {
                format!("{base}/v1/responses")
            }
        }
        _ => {
            if base.ends_with("/chat/completions") {
                base
            } else if base.ends_with("/v1") {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/v1/chat/completions")
            }
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LlmProviderRow {
    pub id: String,
    pub name: String,
    pub api: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub headers_json: String,
    pub compat_json: String,
    pub is_enabled: bool,
    pub sort_order: i64,
    pub auth_type: String,
    pub auth_version: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LlmModelRow {
    pub id: String,
    pub provider_id: String,
    pub model_id: String,
    pub name: Option<String>,
    pub api: Option<String>,
    pub base_url: Option<String>,
    pub reasoning: bool,
    pub input_json: String,
    pub input_limits_json: Option<String>,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    pub cost_input: Option<f64>,
    pub cost_output: Option<f64>,
    pub cost_cache_read: Option<f64>,
    pub cost_cache_write: Option<f64>,
    pub cost_tiers_json: Option<String>,
    pub headers_json: Option<String>,
    pub compat_json: Option<String>,
    pub thinking_level_map_json: Option<String>,
    pub is_enabled: bool,
    pub is_default: bool,
    pub sort_order: i64,
    pub metadata_overrides_json: String,
}

#[derive(Clone, sqlx::FromRow)]
pub struct LlmProviderOAuthRow {
    pub provider_id: String,
    pub credential_ciphertext: String,
    pub expires_at: Option<i64>,
    pub account_label: Option<String>,
    pub status: String,
    pub last_error: Option<String>,
}

impl std::fmt::Debug for LlmProviderOAuthRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmProviderOAuthRow")
            .field("provider_id", &self.provider_id)
            .field("credential_ciphertext", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("account_label", &self.account_label)
            .field("status", &self.status)
            .field("last_error", &self.last_error)
            .finish()
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProviderOAuthStatusRow {
    pub provider_id: String,
    pub expires_at: Option<i64>,
    pub account_label: Option<String>,
    pub status: String,
    pub last_error: Option<String>,
}

#[derive(Clone)]
pub struct OAuthCredentialRecord {
    pub credential: Value,
    pub expires_at: Option<i64>,
    pub account_label: Option<String>,
    pub status: String,
    pub last_error: Option<String>,
}

impl std::fmt::Debug for OAuthCredentialRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthCredentialRecord")
            .field("credential", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("account_label", &self.account_label)
            .field("status", &self.status)
            .field("last_error", &self.last_error)
            .finish()
    }
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, PartialEq, Eq)]
pub struct ProviderRefreshState {
    pub provider_id: String,
    pub last_success_at: Option<i64>,
    pub last_attempt_at: Option<i64>,
    pub failures: i64,
    pub backoff_until: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CostView {
    pub input: f64,
    pub output: f64,
    #[serde(rename = "cacheRead")]
    pub cache_read: f64,
    #[serde(rename = "cacheWrite")]
    pub cache_write: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiers: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelView {
    pub id: String,
    pub provider_id: String,
    pub model_id: String,
    pub name: Option<String>,
    pub api: Option<String>,
    pub base_url: Option<String>,
    pub reasoning: bool,
    pub input: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_limits: Option<Value>,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compat: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level_map: Option<Value>,
    pub is_enabled: bool,
    pub is_default: bool,
    pub sort_order: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderView {
    pub id: String,
    pub name: String,
    pub api: String,
    pub base_url: String,
    pub api_key_set: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_hint: Option<String>,
    pub auth_type: String,
    #[serde(rename = "authMethods")]
    pub auth_methods: Vec<&'static str>,
    pub oauth_connected: bool,
    pub oauth_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth_label: Option<String>,
    pub headers: Value,
    pub compat: Value,
    pub is_enabled: bool,
    pub sort_order: i64,
    pub models: Vec<ModelView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogModelView {
    pub id: String,
    pub model_id: String,
    pub name: Option<String>,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    pub reasoning: bool,
    pub input: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level_map: Option<Value>,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogProviderView {
    pub id: String,
    pub name: String,
    pub models: Vec<CatalogModelView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogResponse {
    pub providers: Vec<CatalogProviderView>,
}

fn api_key_hint(key: Option<&str>) -> Option<String> {
    let key = key?;
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 4 {
        return Some("••••".to_string());
    }
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    Some(format!("••••{suffix}"))
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

static LLM_CACHE_REVISION: AtomicU64 = AtomicU64::new(0);

/// Invalidate the in-memory LLM snapshot cache hook (Section 3 consumes this
/// revision counter). Any provider/model/auth write bumps the revision.
pub fn invalidate_llm_cache() {
    LLM_CACHE_REVISION.fetch_add(1, Ordering::SeqCst);
    crate::llm_refresh::invalidate_snapshot_cache();
}

pub fn invalidate_llm_cache_for_pool(pool: &DbPool) {
    LLM_CACHE_REVISION.fetch_add(1, Ordering::SeqCst);
    crate::llm_refresh::invalidate_snapshot_cache_for_pool(pool);
}

pub fn llm_cache_revision() -> u64 {
    LLM_CACHE_REVISION.load(Ordering::SeqCst)
}

pub(crate) fn oauth_aad(provider_id: &str) -> String {
    format!("llm-oauth:{provider_id}")
}

pub(crate) fn encrypt_oauth_credential_with(
    store: &SecretStore,
    provider_id: &str,
    credential: &Value,
) -> anyhow::Result<String> {
    store
        .encrypt_json(&oauth_aad(provider_id), credential)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

pub(crate) fn encrypt_oauth_credential(provider_id: &str, credential: &Value) -> anyhow::Result<String> {
    encrypt_oauth_credential_with(&SecretStore::global(), provider_id, credential)
}

pub(crate) fn decrypt_oauth_credential_with(
    store: &SecretStore,
    provider_id: &str,
    ciphertext: &str,
) -> anyhow::Result<Value> {
    store
        .decrypt_json(&oauth_aad(provider_id), ciphertext)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

pub(crate) fn decrypt_oauth_credential(provider_id: &str, ciphertext: &str) -> anyhow::Result<Value> {
    decrypt_oauth_credential_with(&SecretStore::global(), provider_id, ciphertext)
}

pub(crate) fn oauth_access_token(credential: &Value) -> Option<&str> {
    ["access_token", "access", "accessToken"]
        .iter()
        .find_map(|key| credential.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub(crate) fn oauth_token_hash_from_credential(credential: &Value) -> Option<String> {
    let token = oauth_access_token(credential)?;
    Some(format!("{:x}", Sha256::digest(token.as_bytes())))
}

async fn get_provider_oauth_row(
    pool: &DbPool,
    provider_id: &str,
) -> anyhow::Result<Option<LlmProviderOAuthRow>> {
    Ok(sqlx::query_as(
        "SELECT provider_id, credential_ciphertext, expires_at, account_label, status, last_error \
         FROM llm_provider_oauth WHERE provider_id = ?",
    )
    .bind(provider_id)
    .fetch_optional(pool)
    .await?)
}

pub(crate) async fn read_provider_oauth_credential_with_store(
    store: &SecretStore,
    pool: &DbPool,
    provider_id: &str,
) -> anyhow::Result<Option<OAuthCredentialRecord>> {
    let Some(row) = get_provider_oauth_row(pool, provider_id).await? else {
        return Ok(None);
    };
    let credential = decrypt_oauth_credential_with(store, provider_id, &row.credential_ciphertext)?;
    Ok(Some(OAuthCredentialRecord {
        credential,
        expires_at: row.expires_at,
        account_label: row.account_label,
        status: row.status,
        last_error: row.last_error,
    }))
}

pub(crate) async fn read_provider_oauth_credential(
    pool: &DbPool,
    provider_id: &str,
) -> anyhow::Result<Option<OAuthCredentialRecord>> {
    let store = SecretStore::global();
    read_provider_oauth_credential_with_store(&store, pool, provider_id).await
}

/// Persist an encrypted OAuth credential and switch the provider to OAuth,
/// clearing any API key and invalidating cached refresh state.
pub(crate) async fn save_provider_oauth_credential(
    pool: &DbPool,
    provider_id: &str,
    credential: &Value,
    expires_at: Option<i64>,
    account_label: Option<&str>,
) -> anyhow::Result<()> {
    let store = SecretStore::global();
    save_provider_oauth_credential_with_store(
        &store,
        pool,
        provider_id,
        credential,
        expires_at,
        account_label,
    )
    .await
}

pub(crate) async fn save_provider_oauth_credential_with_store(
    store: &SecretStore,
    pool: &DbPool,
    provider_id: &str,
    credential: &Value,
    expires_at: Option<i64>,
    account_label: Option<&str>,
) -> anyhow::Result<()> {
    let ciphertext = encrypt_oauth_credential_with(store, provider_id, credential)?;
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE llm_providers SET auth_type = ?, api_key = NULL, \
         auth_version = auth_version + 1, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
    )
    .bind(AUTH_TYPE_OAUTH)
    .bind(provider_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        anyhow::bail!("provider not found");
    }
    sqlx::query(
        "INSERT INTO llm_provider_oauth \
         (provider_id, credential_ciphertext, expires_at, account_label, status, last_error) \
         VALUES (?, ?, ?, ?, ?, NULL) \
         ON CONFLICT(provider_id) DO UPDATE SET \
           credential_ciphertext = excluded.credential_ciphertext, \
           expires_at = excluded.expires_at, \
           account_label = excluded.account_label, \
           status = excluded.status, \
           last_error = NULL, \
           updated_at = CURRENT_TIMESTAMP",
    )
    .bind(provider_id)
    .bind(&ciphertext)
    .bind(expires_at)
    .bind(account_label)
    .bind(OAUTH_STATUS_CONNECTED)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM llm_provider_refresh WHERE provider_id = ?")
        .bind(provider_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    invalidate_llm_cache_for_pool(pool);
    Ok(())
}

/// Remove the OAuth credential and switch the provider to unauthenticated
/// (`none`), clearing any API key and incrementing `auth_version`. Provider and
/// models are retained.
pub(crate) async fn delete_provider_oauth_credential(
    pool: &DbPool,
    provider_id: &str,
) -> anyhow::Result<bool> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE llm_providers SET auth_type = ?, api_key = NULL, \
         auth_version = auth_version + 1, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
    )
    .bind(AUTH_TYPE_NONE)
    .bind(provider_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query("DELETE FROM llm_provider_oauth WHERE provider_id = ?")
        .bind(provider_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM llm_provider_refresh WHERE provider_id = ?")
        .bind(provider_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    invalidate_llm_cache_for_pool(pool);
    Ok(true)
}

pub(crate) async fn update_provider_oauth_status(
    pool: &DbPool,
    provider_id: &str,
    status: &str,
    last_error: Option<&str>,
) -> anyhow::Result<()> {
    if !matches!(status, OAUTH_STATUS_CONNECTED | OAUTH_STATUS_EXPIRED | OAUTH_STATUS_ERROR) {
        anyhow::bail!("invalid oauth status: {status}");
    }
    let sanitized = last_error.map(|error| redact_error(error));
    sqlx::query(
        "UPDATE llm_provider_oauth SET status = ?, last_error = ?, \
         updated_at = CURRENT_TIMESTAMP WHERE provider_id = ?",
    )
    .bind(status)
    .bind(sanitized)
    .bind(provider_id)
    .execute(pool)
    .await?;
    invalidate_provider_refresh(pool, provider_id).await?;
    invalidate_llm_cache_for_pool(pool);
    Ok(())
}

/// Update an OAuth credential after a token refresh, atomically encrypting
/// the new credential, updating expiry/status and bumping `auth_version`.
pub(crate) async fn update_provider_oauth_credential(
    pool: &DbPool,
    provider_id: &str,
    credential: &Value,
    expires_at: Option<i64>,
    account_label: Option<&str>,
) -> anyhow::Result<()> {
    let ciphertext = encrypt_oauth_credential(provider_id, credential)?;
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE llm_provider_oauth SET credential_ciphertext = ?, expires_at = ?, \
         account_label = COALESCE(?, account_label), status = ?, last_error = NULL, \
         updated_at = CURRENT_TIMESTAMP WHERE provider_id = ?",
    )
    .bind(&ciphertext)
    .bind(expires_at)
    .bind(account_label)
    .bind(OAUTH_STATUS_CONNECTED)
    .bind(provider_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        anyhow::bail!("provider OAuth credential not found");
    }
    let provider = sqlx::query(
        "UPDATE llm_providers SET auth_type = ?, api_key = NULL, \
         auth_version = auth_version + 1, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
    )
    .bind(AUTH_TYPE_OAUTH)
    .bind(provider_id)
    .execute(&mut *tx)
    .await?;
    if provider.rows_affected() == 0 {
        anyhow::bail!("provider not found");
    }
    tx.commit().await?;
    invalidate_llm_cache_for_pool(pool);
    Ok(())
}

/// Find (or create) the provider row representing a built-in OAuth provider
/// after a successful login. Fresh login creates the row with the catalog id
/// so a subsequent `connect` call can merge models into it directly.
pub(crate) async fn ensure_provider_for_oauth_login(
    pool: &DbPool,
    oauth_provider_id: &str,
) -> anyhow::Result<LlmProviderRow> {
    let catalog = find_catalog_provider(Some(oauth_provider_id), None, None, None, None)
        .ok_or_else(|| anyhow::anyhow!("OAuth provider is not in the built-in catalog"))?;
    let catalog_base = normalize_provider_base_url(&catalog.api, &catalog.base_url)
        .unwrap_or_else(|_| catalog.base_url.trim_end_matches('/').to_string());
    let rows: Vec<LlmProviderRow> = sqlx::query_as(
        "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
         auth_type, auth_version FROM llm_providers",
    )
    .fetch_all(pool)
    .await?;
    if let Some(row) = rows.iter().find(|row| row.id == oauth_provider_id) {
        return Ok(row.clone());
    }
    if let Some(row) = rows.iter().find(|row| {
        row.api == catalog.api
            && normalize_provider_base_url(&row.api, &row.base_url)
                .map(|value| value == catalog_base)
                .unwrap_or(false)
    }) {
        return Ok(row.clone());
    }
    if let Some(row) = rows.iter().find(|row| {
        row.name.eq_ignore_ascii_case(&catalog.id)
            || row.name.eq_ignore_ascii_case(&catalog.name)
    }) {
        return Ok(row.clone());
    }
    let base_name = if catalog.name.trim().is_empty() {
        catalog.id.clone()
    } else {
        catalog.name.trim().to_string()
    };
    let mut name = base_name.clone();
    if rows.iter().any(|row| row.name.eq_ignore_ascii_case(&name)) {
        name = format!("{base_name} (OAuth)");
    }
    let mut suffix = 2;
    while rows.iter().any(|row| row.name.eq_ignore_ascii_case(&name)) {
        name = format!("{base_name} (OAuth {suffix})");
        suffix += 1;
    }
    let base_url = normalize_provider_base_url(&catalog.api, &catalog.base_url)
        .unwrap_or_else(|_| catalog.base_url.clone());
    sqlx::query(
        "INSERT INTO llm_providers \
         (id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
          auth_type, auth_version, created_by, updated_by) \
         VALUES (?, ?, ?, ?, NULL, '{}', '{}', 1, 0, ?, 0, 'oauth', 'oauth')",
    )
    .bind(&catalog.id)
    .bind(&name)
    .bind(&catalog.api)
    .bind(&base_url)
    .bind(AUTH_TYPE_OAUTH)
    .execute(pool)
    .await?;
    get_provider_row(pool, &catalog.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("provider was not created"))
}

pub fn refresh_backoff_ms(failures: i64) -> i64 {
    if failures <= 0 {
        return 0;
    }
    let exponent = (failures - 1).min(20) as u32;
    let multiplier = 1i64.checked_shl(exponent).unwrap_or(i64::MAX);
    REFRESH_BACKOFF_BASE_MS
        .saturating_mul(multiplier)
        .min(REFRESH_BACKOFF_MAX_MS)
}

pub fn provider_refresh_ttl_ms(provider_id: &str, base_url: &str) -> i64 {
    let lower = base_url.trim().to_ascii_lowercase();
    let host_port = lower
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or_default())
        .unwrap_or(lower.as_str());
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    if matches!(host, "localhost" | "127.0.0.1" | "::1") {
        return 5 * 60 * 1000;
    }
    if matches!(
        provider_id,
        "openrouter" | "vercel-ai-gateway" | "opencode" | "opencode-go" | "ant-ling"
            | "commandcode"
    ) {
        return 3 * 60 * 60 * 1000;
    }
    if crate::model_catalog::providers()
        .iter()
        .any(|provider| provider.id == provider_id)
    {
        return 12 * 60 * 60 * 1000;
    }
    60 * 60 * 1000
}

pub async fn read_provider_refresh_state(
    pool: &DbPool,
    provider_id: &str,
) -> anyhow::Result<Option<ProviderRefreshState>> {
    Ok(sqlx::query_as(
        "SELECT provider_id, last_success_at, last_attempt_at, failures, backoff_until, last_error \
         FROM llm_provider_refresh WHERE provider_id = ?",
    )
    .bind(provider_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn record_provider_refresh_success(
    pool: &DbPool,
    provider_id: &str,
    at_ms: i64,
) -> anyhow::Result<ProviderRefreshState> {
    sqlx::query(
        "INSERT INTO llm_provider_refresh \
         (provider_id, last_success_at, last_attempt_at, failures, backoff_until, last_error, updated_at) \
         VALUES (?, ?, ?, 0, NULL, NULL, CURRENT_TIMESTAMP) \
         ON CONFLICT(provider_id) DO UPDATE SET \
           last_success_at = excluded.last_success_at, \
           last_attempt_at = excluded.last_attempt_at, \
           failures = 0, \
           backoff_until = NULL, \
           last_error = NULL, \
           updated_at = CURRENT_TIMESTAMP",
    )
    .bind(provider_id)
    .bind(at_ms)
    .bind(at_ms)
    .execute(pool)
    .await?;
    Ok(ProviderRefreshState {
        provider_id: provider_id.to_string(),
        last_success_at: Some(at_ms),
        last_attempt_at: Some(at_ms),
        failures: 0,
        backoff_until: None,
        last_error: None,
    })
}

pub async fn record_provider_refresh_failure(
    pool: &DbPool,
    provider_id: &str,
    error: &str,
    at_ms: i64,
) -> anyhow::Result<ProviderRefreshState> {
    let mut tx = pool.begin().await?;
    let existing: Option<(Option<i64>, i64)> = sqlx::query_as(
        "SELECT last_success_at, failures FROM llm_provider_refresh WHERE provider_id = ?",
    )
    .bind(provider_id)
    .fetch_optional(&mut *tx)
    .await?;
    let last_success_at = existing.as_ref().and_then(|row| row.0);
    let failures = existing
        .map(|row| row.1)
        .unwrap_or(0)
        .saturating_add(1);
    let backoff_until = at_ms.saturating_add(refresh_backoff_ms(failures));
    let last_error = redact_error(error);
    sqlx::query(
        "INSERT INTO llm_provider_refresh \
         (provider_id, last_success_at, last_attempt_at, failures, backoff_until, last_error, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, CURRENT_TIMESTAMP) \
         ON CONFLICT(provider_id) DO UPDATE SET \
           last_success_at = excluded.last_success_at, \
           last_attempt_at = excluded.last_attempt_at, \
           failures = excluded.failures, \
           backoff_until = excluded.backoff_until, \
           last_error = excluded.last_error, \
           updated_at = CURRENT_TIMESTAMP",
    )
    .bind(provider_id)
    .bind(last_success_at)
    .bind(at_ms)
    .bind(failures)
    .bind(backoff_until)
    .bind(&last_error)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let last_error = Some(last_error);
    Ok(ProviderRefreshState {
        provider_id: provider_id.to_string(),
        last_success_at,
        last_attempt_at: Some(at_ms),
        failures,
        backoff_until: Some(backoff_until),
        last_error,
    })
}

pub async fn invalidate_provider_refresh(pool: &DbPool, provider_id: &str) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM llm_provider_refresh WHERE provider_id = ?")
        .bind(provider_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn invalidate_all_provider_refresh(pool: &DbPool) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM llm_provider_refresh")
        .execute(pool)
        .await?;
    Ok(())
}

pub fn parse_metadata_overrides(raw: &str) -> BTreeSet<String> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .map(|object| {
            object
                .into_iter()
                .filter_map(|(key, value)| {
                    (value.as_bool() == Some(true)).then_some(key)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn metadata_overrides_to_json(fields: &BTreeSet<String>) -> String {
    let mut object = Map::new();
    for field in fields {
        object.insert(field.clone(), Value::Bool(true));
    }
    serde_json::to_string(&Value::Object(object)).unwrap_or_else(|_| "{}".to_string())
}

pub fn set_metadata_overrides(raw: &str, fields: &[&str]) -> String {
    let mut current = parse_metadata_overrides(raw);
    for field in fields {
        let field = field.trim();
        if !field.is_empty() {
            current.insert(field.to_string());
        }
    }
    metadata_overrides_to_json(&current)
}

pub fn clear_metadata_overrides(raw: &str, fields: &[&str]) -> String {
    let mut current = parse_metadata_overrides(raw);
    for field in fields {
        current.remove(field.trim());
    }
    metadata_overrides_to_json(&current)
}

pub fn merge_metadata_with_overrides(
    current: &Value,
    candidate: &Value,
    overrides_raw: &str,
) -> Value {
    let overrides = parse_metadata_overrides(overrides_raw);
    let mut merged = current.as_object().cloned().unwrap_or_default();
    if let Some(candidate_object) = candidate.as_object() {
        for (key, value) in candidate_object {
            if !overrides.contains(key) {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(merged)
}

fn provider_oauth_summary(
    auth_type: &str,
    oauth: Option<&ProviderOAuthStatusRow>,
    now: i64,
) -> (bool, String, Option<String>) {
    if auth_type != AUTH_TYPE_OAUTH {
        return (false, OAUTH_STATUS_DISCONNECTED.to_string(), None);
    }
    let Some(oauth) = oauth else {
        return (false, OAUTH_STATUS_DISCONNECTED.to_string(), None);
    };
    let effective_status = if oauth.status == OAUTH_STATUS_ERROR {
        OAUTH_STATUS_ERROR
    } else if oauth.status == OAUTH_STATUS_EXPIRED
        || oauth.expires_at.is_some_and(|expires_at| expires_at <= now)
    {
        OAUTH_STATUS_EXPIRED
    } else {
        OAUTH_STATUS_CONNECTED
    };
    (
        true,
        effective_status.to_string(),
        oauth.account_label.clone(),
    )
}

fn model_cost(row: &LlmModelRow) -> Option<CostView> {
    match (
        row.cost_input,
        row.cost_output,
        row.cost_cache_read,
        row.cost_cache_write,
    ) {
        (Some(input), Some(output), Some(cache_read), Some(cache_write)) => Some(CostView {
            input,
            output,
            cache_read,
            cache_write,
            tiers: row
                .cost_tiers_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .filter(|value| !value.is_null()),
        }),
        _ => None,
    }
}

impl From<&LlmModelRow> for ModelView {
    fn from(row: &LlmModelRow) -> Self {
        let input = serde_json::from_str::<Vec<String>>(&row.input_json)
            .unwrap_or_else(|_| vec!["text".to_string()]);
        Self {
            id: row.id.clone(),
            provider_id: row.provider_id.clone(),
            model_id: row.model_id.clone(),
            name: row.name.clone(),
            api: row.api.clone(),
            base_url: row.base_url.clone(),
            reasoning: row.reasoning,
            input,
            input_limits: row.input_limits_json.as_deref().and_then(parse_optional_json),
            context_window: row.context_window,
            max_tokens: row.max_tokens,
            cost: model_cost(row),
            headers: row.headers_json.as_deref().and_then(parse_optional_json),
            compat: row.compat_json.as_deref().and_then(parse_optional_json),
            thinking_level_map: row
                .thinking_level_map_json
                .as_deref()
                .and_then(parse_optional_json),
            is_enabled: row.is_enabled,
            is_default: row.is_default,
            sort_order: row.sort_order,
        }
    }
}

fn provider_view(
    row: LlmProviderRow,
    models: Vec<ModelView>,
    oauth: Option<&ProviderOAuthStatusRow>,
    now: i64,
) -> ProviderView {
    let effective_api_key = if row.auth_type == AUTH_TYPE_API_KEY {
        row.api_key.as_deref().filter(|value| !value.trim().is_empty())
    } else {
        None
    };
    let (oauth_connected, oauth_status, oauth_label) =
        provider_oauth_summary(&row.auth_type, oauth, now);
    let auth_methods = provider_auth_metadata(&row.id).auth_methods;
    ProviderView {
        id: row.id,
        name: row.name,
        api: row.api,
        base_url: row.base_url,
        api_key_set: effective_api_key.is_some(),
        api_key_hint: api_key_hint(effective_api_key),
        auth_type: row.auth_type,
        auth_methods,
        oauth_connected,
        oauth_status,
        oauth_label,
        headers: parse_json_object(&row.headers_json),
        compat: parse_json_object(&row.compat_json),
        is_enabled: row.is_enabled,
        sort_order: row.sort_order,
        models,
    }
}

async fn get_provider_oauth_status(
    pool: &DbPool,
    provider_id: &str,
) -> anyhow::Result<Option<ProviderOAuthStatusRow>> {
    Ok(sqlx::query_as(
        "SELECT provider_id, expires_at, account_label, status, last_error \
         FROM llm_provider_oauth WHERE provider_id = ?",
    )
    .bind(provider_id)
    .fetch_optional(pool)
    .await?)
}

async fn load_provider_view(pool: &DbPool, id: &str) -> anyhow::Result<Option<ProviderView>> {
    let Some(row) = get_provider_row(pool, id).await? else {
        return Ok(None);
    };
    let models = provider_models(pool, id).await?;
    let oauth = get_provider_oauth_status(pool, id).await?;
    Ok(Some(provider_view(row, models, oauth.as_ref(), now_ms())))
}

pub async fn list_providers(pool: &DbPool, include_disabled: bool) -> anyhow::Result<Vec<ProviderView>> {
    let revision = crate::llm_refresh::pool_cache_revision(pool);
    if let Some(cached) =
        crate::llm_refresh::cache_get_providers(pool, revision, include_disabled)
    {
        return Ok(cached);
    }
    let providers = list_providers_uncached(pool, include_disabled).await?;
    crate::llm_refresh::cache_put_providers(pool, revision, include_disabled, &providers);
    Ok(providers)
}

async fn list_providers_uncached(pool: &DbPool, include_disabled: bool) -> anyhow::Result<Vec<ProviderView>> {
    let providers: Vec<LlmProviderRow> = if include_disabled {
        sqlx::query_as(
            "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
             auth_type, auth_version \
             FROM llm_providers ORDER BY sort_order, name COLLATE NOCASE",
        )
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
             auth_type, auth_version \
             FROM llm_providers WHERE is_enabled = 1 ORDER BY sort_order, name COLLATE NOCASE",
        )
        .fetch_all(pool)
        .await?
    };

    let models: Vec<LlmModelRow> = if include_disabled {
        sqlx::query_as(
            "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
             input_limits_json, context_window, max_tokens, cost_input, cost_output, \
             cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
             thinking_level_map_json, is_enabled, is_default, sort_order, metadata_overrides_json \
             FROM llm_models ORDER BY sort_order, model_id",
        )
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
             input_limits_json, context_window, max_tokens, cost_input, cost_output, \
             cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
             thinking_level_map_json, is_enabled, is_default, sort_order, metadata_overrides_json \
             FROM llm_models WHERE is_enabled = 1 ORDER BY sort_order, model_id",
        )
        .fetch_all(pool)
        .await?
    };

    let oauth_rows: Vec<ProviderOAuthStatusRow> = sqlx::query_as(
        "SELECT provider_id, expires_at, account_label, status, last_error \
         FROM llm_provider_oauth",
    )
    .fetch_all(pool)
    .await?;
    let mut oauth_by_provider: BTreeMap<String, ProviderOAuthStatusRow> = BTreeMap::new();
    for row in oauth_rows {
        oauth_by_provider.insert(row.provider_id.clone(), row);
    }

    let mut grouped: BTreeMap<String, Vec<ModelView>> = BTreeMap::new();
    for model in &models {
        grouped
            .entry(model.provider_id.clone())
            .or_default()
            .push(ModelView::from(model));
    }

    let now = now_ms();
    Ok(providers
        .into_iter()
        .map(|provider| {
            let models = grouped.remove(&provider.id).unwrap_or_default();
            let oauth = oauth_by_provider.get(&provider.id);
            provider_view(provider, models, oauth, now)
        })
        .collect())
}

pub(crate) async fn get_provider_row(pool: &DbPool, id: &str) -> anyhow::Result<Option<LlmProviderRow>> {
    Ok(sqlx::query_as(
        "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
         auth_type, auth_version \
         FROM llm_providers WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

async fn get_model_row(pool: &DbPool, id: &str) -> anyhow::Result<Option<LlmModelRow>> {
    Ok(sqlx::query_as(
        "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
         input_limits_json, context_window, max_tokens, cost_input, cost_output, \
         cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
         thinking_level_map_json, is_enabled, is_default, sort_order, metadata_overrides_json \
         FROM llm_models WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

/// Whether a model and its provider are currently selectable.
pub async fn model_is_enabled(pool: &DbPool, model_id: &str) -> anyhow::Result<bool> {
    let Some(model) = get_model_row(pool, model_id).await? else {
        return Ok(false);
    };
    if !model.is_enabled {
        return Ok(false);
    }
    let Some(provider) = get_provider_row(pool, &model.provider_id).await? else {
        return Ok(false);
    };
    Ok(provider.is_enabled)
}

async fn provider_models(pool: &DbPool, provider_id: &str) -> anyhow::Result<Vec<ModelView>> {
    let rows: Vec<LlmModelRow> = sqlx::query_as(
        "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
         input_limits_json, context_window, max_tokens, cost_input, cost_output, \
         cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
         thinking_level_map_json, is_enabled, is_default, sort_order, metadata_overrides_json \
         FROM llm_models WHERE provider_id = ? ORDER BY sort_order, model_id",
    )
    .bind(provider_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(ModelView::from).collect())
}

#[derive(Debug, Deserialize)]
pub struct ProviderCreate {
    pub name: String,
    pub api: Option<String>,
    pub base_url: String,
    pub api_key: Option<String>,
    pub headers: Option<Value>,
    pub compat: Option<Value>,
    pub is_enabled: Option<bool>,
    pub sort_order: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ProviderUpdate {
    pub name: Option<String>,
    pub api: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub headers: Option<Value>,
    pub compat: Option<Value>,
    pub is_enabled: Option<bool>,
    pub sort_order: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CostInput {
    pub input: Option<f64>,
    pub output: Option<f64>,
    #[serde(rename = "cacheRead", alias = "cache_read")]
    pub cache_read: Option<f64>,
    #[serde(rename = "cacheWrite", alias = "cache_write")]
    pub cache_write: Option<f64>,
}

impl CostInput {
    fn complete(&self) -> ApiResult<(f64, f64, f64, f64)> {
        let values = (self.input, self.output, self.cache_read, self.cache_write);
        match values {
            (Some(input), Some(output), Some(cache_read), Some(cache_write))
                if input >= 0.0 && output >= 0.0 && cache_read >= 0.0 && cache_write >= 0.0 =>
            {
                Ok((input, output, cache_read, cache_write))
            }
            _ => Err(api_error(
                StatusCode::BAD_REQUEST,
                "cost must provide input, output, cacheRead and cacheWrite (all >= 0)",
            )),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ModelCreate {
    pub model_id: String,
    pub name: Option<String>,
    pub api: Option<String>,
    pub base_url: Option<String>,
    pub reasoning: Option<bool>,
    pub input: Option<Vec<String>>,
    pub input_limits: Option<Value>,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    pub cost: Option<CostInput>,
    pub cost_tiers: Option<Value>,
    pub headers: Option<Value>,
    pub compat: Option<Value>,
    pub thinking_level_map: Option<Value>,
    pub is_enabled: Option<bool>,
    pub sort_order: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ModelUpdate {
    pub model_id: Option<String>,
    pub name: Option<String>,
    pub api: Option<String>,
    pub base_url: Option<String>,
    pub reasoning: Option<bool>,
    pub input: Option<Vec<String>>,
    pub input_limits: Option<Value>,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    pub cost: Option<CostInput>,
    pub cost_tiers: Option<Value>,
    pub headers: Option<Value>,
    pub compat: Option<Value>,
    pub thinking_level_map: Option<Value>,
    pub is_enabled: Option<bool>,
    pub sort_order: Option<i64>,
}

fn validate_input(input: &[String]) -> ApiResult<Vec<String>> {
    let mut out = Vec::new();
    for item in input {
        let value = item.trim().to_ascii_lowercase();
        if value != "text" && value != "image" {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                format!("unsupported input modality: {item}"),
            ));
        }
        if !out.contains(&value) {
            out.push(value);
        }
    }
    if out.is_empty() {
        out.push("text".to_string());
    }
    Ok(out)
}

fn validate_positive(value: Option<i64>, name: &str) -> ApiResult<Option<i64>> {
    if let Some(value) = value {
        if value <= 0 {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                format!("{name} must be positive"),
            ));
        }
    }
    Ok(value)
}

fn model_insert_params(input: &ModelCreate) -> ApiResult<(
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
    String,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
    i64,
)> {
    let model_id = input.model_id.trim().to_string();
    if model_id.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "model_id is required"));
    }
    if let Some(api) = input.api.as_deref() {
        validate_supported_api(api)?;
    }
    let base_url = match input.base_url.as_deref() {
        Some(base_url) => Some(
            normalize_base_url_strict(base_url)
                .map_err(|message| field_validation_error("base_url", message))?,
        ),
        None => None,
    };
    let default_input = vec!["text".to_string()];
    let modalities = validate_input(input.input.as_deref().unwrap_or(&default_input))?;
    let context_window = validate_positive(input.context_window, "context_window")?;
    let max_tokens = validate_positive(input.max_tokens, "max_tokens")?;
    let (cost_input, cost_output, cost_cache_read, cost_cache_write) = match &input.cost {
        Some(cost) => {
            let (i, o, cr, cw) = cost.complete()?;
            (Some(i), Some(o), Some(cr), Some(cw))
        }
        None => (None, None, None, None),
    };
    Ok((
        model_id,
        input.name.clone().filter(|v| !v.trim().is_empty()),
        input.api.clone(),
        base_url,
        input.reasoning.unwrap_or(false),
        serde_json::to_string(&modalities).unwrap_or_else(|_| "[\"text\"]".to_string()),
        json_to_string(&input.input_limits),
        context_window,
        max_tokens,
        cost_input,
        cost_output,
        cost_cache_read,
        cost_cache_write,
        json_to_string(&input.cost_tiers),
        json_to_string(&input.headers),
        json_to_string(&input.compat),
        json_to_string(&input.thinking_level_map),
        input.is_enabled.unwrap_or(true),
        input.sort_order.unwrap_or(0),
    ))
}

pub async fn create_provider(
    pool: &DbPool,
    input: ProviderCreate,
    user_id: &str,
) -> ApiResult<ProviderView> {
    let name = input.name.trim().to_string();
    if name.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "name is required"));
    }
    let api = input.api.unwrap_or_else(|| "openai-completions".to_string());
    validate_supported_api(&api)?;
    let base_url = normalize_provider_base_url(&api, &input.base_url)
        .map_err(|message| field_validation_error("base_url", message))?;
    let id = gen_prefix_random_id("lp", 16);
    let headers = input
        .headers
        .as_ref()
        .map(|v| v.to_string())
        .unwrap_or_else(|| "{}".to_string());
    let compat = input
        .compat
        .as_ref()
        .map(|v| v.to_string())
        .unwrap_or_else(|| "{}".to_string());
    let api_key = input.api_key.filter(|v| !v.trim().is_empty());
    let auth_type = if api_key.is_some() {
        AUTH_TYPE_API_KEY
    } else {
        AUTH_TYPE_NONE
    };

    let result = sqlx::query(
        "INSERT INTO llm_providers \
         (id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
          auth_type, auth_version, created_by, updated_by) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(&api)
    .bind(&base_url)
    .bind(api_key)
    .bind(headers)
    .bind(compat)
    .bind(input.is_enabled.unwrap_or(true))
    .bind(input.sort_order.unwrap_or(0))
    .bind(auth_type)
    .bind(user_id)
    .bind(user_id)
    .execute(pool)
    .await;

    match result {
        Ok(_) => {
            let _ = invalidate_provider_refresh(pool, &id).await;
            invalidate_llm_cache_for_pool(pool);
            load_provider_view(pool, &id)
                .await
                .map_err(internal_error)?
                .ok_or_else(|| api_error(StatusCode::INTERNAL_SERVER_ERROR, PROVIDER_NOT_FOUND))
        }
        Err(error) if is_unique_violation(&error) => Err(api_error(
            StatusCode::CONFLICT,
            "provider name already exists",
        )),
        Err(error) => Err(internal_error(error)),
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(db) => {
            let message = db.message().to_ascii_lowercase();
            message.contains("unique") || message.contains("constraint")
        }
        _ => false,
    }
}

pub async fn update_provider(
    pool: &DbPool,
    id: &str,
    input: ProviderUpdate,
    user_id: &str,
) -> ApiResult<ProviderView> {
    let current = get_provider_row(pool, id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))?;

    let name = input.name.map(|v| v.trim().to_string()).unwrap_or(current.name);
    if name.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "name is required"));
    }
    let api = input.api.unwrap_or(current.api);
    validate_supported_api(&api)?;
    let base_url = match input.base_url {
        Some(value) => normalize_provider_base_url(&api, &value)
            .map_err(|message| field_validation_error("base_url", message))?,
        None => normalize_provider_base_url(&api, &current.base_url)
            .unwrap_or_else(|_| current.base_url.clone()),
    };
    let explicit_auth_update = input.api_key.is_some();
    let (api_key, auth_type, auth_changed) = match input.api_key {
        Some(value) if value.trim().is_empty() => (
            None,
            AUTH_TYPE_NONE.to_string(),
            current.auth_type != AUTH_TYPE_NONE || current.api_key.is_some(),
        ),
        Some(value) => (
            Some(value.clone()),
            AUTH_TYPE_API_KEY.to_string(),
            current.auth_type != AUTH_TYPE_API_KEY || current.api_key.as_deref() != Some(value.as_str()),
        ),
        None => (current.api_key.clone(), current.auth_type.clone(), false),
    };
    let headers = input
        .headers
        .map(|v| v.to_string())
        .unwrap_or(current.headers_json);
    let compat = input
        .compat
        .map(|v| v.to_string())
        .unwrap_or(current.compat_json);
    let is_enabled = input.is_enabled.unwrap_or(current.is_enabled);
    let sort_order = input.sort_order.unwrap_or(current.sort_order);

    let mut tx = pool.begin().await.map_err(internal_error)?;
    let oauth_existed: bool = if explicit_auth_update {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM llm_provider_oauth WHERE provider_id = ?)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal_error)?
    } else {
        false
    };
    let auth_materially_changed = auth_changed || (explicit_auth_update && oauth_existed);
    let auth_version = current.auth_version + i64::from(auth_materially_changed);
    let result = sqlx::query(
        "UPDATE llm_providers SET name = ?, api = ?, base_url = ?, api_key = ?, headers_json = ?, \
         compat_json = ?, is_enabled = ?, sort_order = ?, auth_type = ?, auth_version = ?, \
         updated_by = ?, updated_at = CURRENT_TIMESTAMP \
         WHERE id = ?",
    )
    .bind(&name)
    .bind(&api)
    .bind(&base_url)
    .bind(&api_key)
    .bind(&headers)
    .bind(&compat)
    .bind(is_enabled)
    .bind(sort_order)
    .bind(&auth_type)
    .bind(auth_version)
    .bind(user_id)
    .bind(id)
    .execute(&mut *tx)
    .await;
    if let Err(error) = result {
        return Err(if is_unique_violation(&error) {
            api_error(StatusCode::CONFLICT, "provider name already exists")
        } else {
            internal_error(error)
        });
    }
    if explicit_auth_update {
        sqlx::query("DELETE FROM llm_provider_oauth WHERE provider_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
    }
    sqlx::query("DELETE FROM llm_provider_refresh WHERE provider_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
    if !is_enabled {
        sqlx::query("UPDATE llm_models SET is_default = 0 WHERE provider_id = ? AND is_default = 1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
    }
    tx.commit().await.map_err(internal_error)?;
    invalidate_llm_cache_for_pool(pool);

    load_provider_view(pool, id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))
}

pub async fn delete_provider(pool: &DbPool, id: &str) -> ApiResult<()> {
    let result = sqlx::query("DELETE FROM llm_providers WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await
        .map_err(internal_error)?;
    if result.rows_affected() == 0 {
        return Err(api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND));
    }
    let _ = invalidate_provider_refresh(pool, id).await;
    invalidate_llm_cache_for_pool(pool);
    Ok(())
}

pub async fn create_model(
    pool: &DbPool,
    provider_id: &str,
    input: ModelCreate,
    user_id: &str,
) -> ApiResult<ModelView> {
    get_provider_row(pool, provider_id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))?;
    let params = model_insert_params(&input)?;
    let id = gen_prefix_random_id("lm", 16);
    let result = sqlx::query(
        "INSERT INTO llm_models \
         (id, provider_id, model_id, name, api, base_url, reasoning, input_json, input_limits_json, \
          context_window, max_tokens, cost_input, cost_output, cost_cache_read, cost_cache_write, \
          cost_tiers_json, headers_json, compat_json, thinking_level_map_json, is_enabled, sort_order, \
          created_by, updated_by) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(provider_id)
    .bind(&params.0)
    .bind(&params.1)
    .bind(&params.2)
    .bind(&params.3)
    .bind(params.4)
    .bind(&params.5)
    .bind(&params.6)
    .bind(params.7)
    .bind(params.8)
    .bind(params.9)
    .bind(params.10)
    .bind(params.11)
    .bind(params.12)
    .bind(&params.13)
    .bind(&params.14)
    .bind(&params.15)
    .bind(&params.16)
    .bind(params.17)
    .bind(params.18)
    .bind(user_id)
    .bind(user_id)
    .execute(pool)
    .await;

    match result {
        Ok(_) => {
            let _ = invalidate_provider_refresh(pool, provider_id).await;
            invalidate_llm_cache_for_pool(pool);
            let row = get_model_row(pool, &id)
                .await
                .map_err(internal_error)?
                .ok_or_else(|| api_error(StatusCode::INTERNAL_SERVER_ERROR, MODEL_NOT_FOUND))?;
            Ok(ModelView::from(&row))
        }
        Err(error) if is_unique_violation(&error) => Err(api_error(
            StatusCode::CONFLICT,
            "model already exists for this provider",
        )),
        Err(error) => Err(internal_error(error)),
    }
}

pub async fn update_model(
    pool: &DbPool,
    id: &str,
    input: ModelUpdate,
    user_id: &str,
) -> ApiResult<ModelView> {
    let current = get_model_row(pool, id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, MODEL_NOT_FOUND))?;

    let model_id = input.model_id.unwrap_or(current.model_id);
    if model_id.trim().is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "model_id is required"));
    }
    if let Some(api) = input.api.as_deref() {
        validate_supported_api(api)?;
    }
    let input_base_url = match input.base_url.as_deref() {
        Some(base_url) => Some(
            normalize_base_url_strict(base_url)
                .map_err(|message| field_validation_error("base_url", message))?,
        ),
        None => None,
    };
    let mut override_fields: Vec<&str> = Vec::new();
    if input.name.is_some() {
        override_fields.push("name");
    }
    if input.api.is_some() {
        override_fields.push("api");
    }
    if input.base_url.is_some() {
        override_fields.push("base_url");
    }
    if input.reasoning.is_some() {
        override_fields.push("reasoning");
    }
    if input.input.is_some() {
        override_fields.push("input");
    }
    if input.input_limits.is_some() {
        override_fields.push("input_limits");
    }
    if input.context_window.is_some() {
        override_fields.push("context_window");
    }
    if input.max_tokens.is_some() {
        override_fields.push("max_tokens");
    }
    if input.cost.is_some() {
        override_fields.push("cost");
    }
    if input.cost_tiers.is_some() {
        override_fields.push("cost_tiers");
    }
    if input.headers.is_some() {
        override_fields.push("headers");
    }
    if input.compat.is_some() {
        override_fields.push("compat");
    }
    if input.thinking_level_map.is_some() {
        override_fields.push("thinking_level_map");
    }
    let metadata_overrides_json =
        set_metadata_overrides(&current.metadata_overrides_json, &override_fields);

    let modalities = match input.input {
        Some(input) => validate_input(&input)?,
        None => serde_json::from_str::<Vec<String>>(&current.input_json)
            .unwrap_or_else(|_| vec!["text".to_string()]),
    };
    let context_window = match input.context_window {
        Some(value) => validate_positive(Some(value), "context_window")?,
        None => current.context_window,
    };
    let max_tokens = match input.max_tokens {
        Some(value) => validate_positive(Some(value), "max_tokens")?,
        None => current.max_tokens,
    };
    let (cost_input, cost_output, cost_cache_read, cost_cache_write) = match &input.cost {
        Some(cost) => {
            let (i, o, cr, cw) = cost.complete()?;
            (Some(i), Some(o), Some(cr), Some(cw))
        }
        None => (
            current.cost_input,
            current.cost_output,
            current.cost_cache_read,
            current.cost_cache_write,
        ),
    };
    let is_enabled = input.is_enabled.unwrap_or(current.is_enabled);
    let is_default = current.is_default && is_enabled;
    let mut tx = pool.begin().await.map_err(internal_error)?;
    let result = sqlx::query(
        "UPDATE llm_models SET model_id = ?, name = ?, api = ?, base_url = ?, reasoning = ?, \
         input_json = ?, input_limits_json = ?, context_window = ?, max_tokens = ?, cost_input = ?, \
         cost_output = ?, cost_cache_read = ?, cost_cache_write = ?, cost_tiers_json = ?, \
         headers_json = ?, compat_json = ?, thinking_level_map_json = ?, metadata_overrides_json = ?, \
         is_enabled = ?, is_default = ?, sort_order = ?, updated_by = ?, \
         updated_at = CURRENT_TIMESTAMP WHERE id = ?",
    )
    .bind(model_id.trim())
    .bind(input.name.or(current.name))
    .bind(input.api.or(current.api))
    .bind(input_base_url.or(current.base_url))
    .bind(input.reasoning.unwrap_or(current.reasoning))
    .bind(serde_json::to_string(&modalities).unwrap_or_else(|_| "[\"text\"]".to_string()))
    .bind(input.input_limits.map(|v| v.to_string()).or(current.input_limits_json))
    .bind(context_window)
    .bind(max_tokens)
    .bind(cost_input)
    .bind(cost_output)
    .bind(cost_cache_read)
    .bind(cost_cache_write)
    .bind(input.cost_tiers.map(|v| v.to_string()).or(current.cost_tiers_json))
    .bind(input.headers.map(|v| v.to_string()).or(current.headers_json))
    .bind(input.compat.map(|v| v.to_string()).or(current.compat_json))
    .bind(
        input
            .thinking_level_map
            .map(|v| v.to_string())
            .or(current.thinking_level_map_json),
    )
    .bind(&metadata_overrides_json)
    .bind(is_enabled)
    .bind(is_default)
    .bind(input.sort_order.unwrap_or(current.sort_order))
    .bind(user_id)
    .bind(id)
    .execute(&mut *tx)
    .await;
    if let Err(error) = result {
        return Err(if is_unique_violation(&error) {
            api_error(StatusCode::CONFLICT, "model already exists for this provider")
        } else {
            internal_error(error)
        });
    }
    tx.commit().await.map_err(internal_error)?;
    let _ = invalidate_provider_refresh(pool, &current.provider_id).await;
    invalidate_llm_cache_for_pool(pool);

    let row = get_model_row(pool, id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, MODEL_NOT_FOUND))?;
    Ok(ModelView::from(&row))
}

pub async fn delete_model(pool: &DbPool, id: &str) -> ApiResult<()> {
    let current = get_model_row(pool, id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, MODEL_NOT_FOUND))?;
    let result = sqlx::query("DELETE FROM llm_models WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await
        .map_err(internal_error)?;
    if result.rows_affected() == 0 {
        return Err(api_error(StatusCode::NOT_FOUND, MODEL_NOT_FOUND));
    }
    let _ = invalidate_provider_refresh(pool, &current.provider_id).await;
    invalidate_llm_cache_for_pool(pool);
    Ok(())
}

pub async fn set_default_model(pool: &DbPool, id: &str) -> ApiResult<ModelView> {
    let row = get_model_row(pool, id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, MODEL_NOT_FOUND))?;
    if !row.is_enabled {
        return Err(api_error(
            StatusCode::CONFLICT,
            "disabled models cannot be the default",
        ));
    }
    let provider = get_provider_row(pool, &row.provider_id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))?;
    if !provider.is_enabled {
        return Err(api_error(
            StatusCode::CONFLICT,
            "models of a disabled provider cannot be the default",
        ));
    }

    let previous_default_provider: Option<(String,)> =
        sqlx::query_as("SELECT provider_id FROM llm_models WHERE is_default = 1 AND id <> ? LIMIT 1")
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(internal_error)?;
    let mut tx = pool.begin().await.map_err(internal_error)?;
    sqlx::query("UPDATE llm_models SET is_default = 0 WHERE is_default = 1")
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
    sqlx::query("UPDATE llm_models SET is_default = 1, updated_at = CURRENT_TIMESTAMP WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
    tx.commit().await.map_err(internal_error)?;
    let _ = invalidate_provider_refresh(pool, &row.provider_id).await;
    if let Some((previous_provider,)) = previous_default_provider {
        if previous_provider != row.provider_id {
            let _ = invalidate_provider_refresh(pool, &previous_provider).await;
        }
    }
    invalidate_llm_cache_for_pool(pool);

    let row = get_model_row(pool, id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, MODEL_NOT_FOUND))?;
    Ok(ModelView::from(&row))
}

pub async fn catalog(pool: &DbPool) -> anyhow::Result<CatalogResponse> {
    let revision = crate::llm_refresh::pool_cache_revision(pool);
    if let Some(cached) = crate::llm_refresh::cache_get_catalog(pool, revision) {
        return Ok(cached);
    }
    let response = catalog_uncached(pool).await?;
    crate::llm_refresh::cache_put_catalog(pool, revision, &response);
    Ok(response)
}

async fn catalog_uncached(pool: &DbPool) -> anyhow::Result<CatalogResponse> {
    let providers: Vec<LlmProviderRow> = sqlx::query_as(
        "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
         auth_type, auth_version \
         FROM llm_providers WHERE is_enabled = 1 ORDER BY sort_order, name COLLATE NOCASE",
    )
    .fetch_all(pool)
    .await?;
    let models: Vec<LlmModelRow> = sqlx::query_as(
        "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
         input_limits_json, context_window, max_tokens, cost_input, cost_output, \
         cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
         thinking_level_map_json, is_enabled, is_default, sort_order, metadata_overrides_json \
         FROM llm_models WHERE is_enabled = 1 ORDER BY sort_order, model_id",
    )
    .fetch_all(pool)
    .await?;

    let mut grouped: BTreeMap<String, Vec<CatalogModelView>> = BTreeMap::new();
    for row in &models {
        let input = serde_json::from_str::<Vec<String>>(&row.input_json)
            .unwrap_or_else(|_| vec!["text".to_string()]);
        let thinking_level_map = row
            .thinking_level_map_json
            .as_deref()
            .and_then(parse_optional_json);
        grouped.entry(row.provider_id.clone()).or_default().push(CatalogModelView {
            id: row.id.clone(),
            model_id: row.model_id.clone(),
            name: row.name.clone(),
            context_window: row.context_window,
            max_tokens: row.max_tokens,
            reasoning: row.reasoning,
            input,
            thinking_level_map,
            is_default: row.is_default,
        });
    }

    Ok(CatalogResponse {
        providers: providers
            .into_iter()
            .filter_map(|provider| {
                let models = grouped.remove(&provider.id)?;
                Some(CatalogProviderView {
                    id: provider.id,
                    name: provider.name,
                    models,
                })
            })
            .collect(),
    })
}

#[derive(Clone)]
pub struct ResolvedModel {
    pub provider_id: String,
    pub provider_name: String,
    pub model_row_id: String,
    pub model_id: String,
    pub name: String,
    pub api: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub auth_type: String,
    pub auth_version: i64,
    pub oauth_token_hash: Option<String>,
    pub auth: AuthResolution,
    pub headers: BTreeMap<String, String>,
    pub compat: Option<Value>,
    pub thinking_level_map: Option<Value>,
    pub reasoning: bool,
    pub input: Vec<String>,
    pub context_window: u64,
    pub max_tokens: u64,
    pub fingerprint: String,
}


impl std::fmt::Debug for ResolvedModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedModel")
            .field("provider_id", &self.provider_id)
            .field("provider_name", &self.provider_name)
            .field("model_row_id", &self.model_row_id)
            .field("model_id", &self.model_id)
            .field("name", &self.name)
            .field("api", &self.api)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("auth_type", &self.auth_type)
            .field("auth_version", &self.auth_version)
            .field("oauth_token_hash", &self.oauth_token_hash)
            .field("auth", &self.auth)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("compat", &self.compat)
            .field("thinking_level_map", &self.thinking_level_map)
            .field("reasoning", &self.reasoning)
            .field("input", &self.input)
            .field("context_window", &self.context_window)
            .field("max_tokens", &self.max_tokens)
            .field("fingerprint", &self.fingerprint)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedSelection {
    pub model: ResolvedModel,
    pub fallback: bool,
}

impl ResolvedModel {
    pub fn is_oauth(&self) -> bool {
        self.auth.oauth
    }

    pub fn oauth_access_token(&self) -> Option<&str> {
        self.auth.access_token.as_deref()
    }

    pub fn auth_headers(&self) -> &BTreeMap<String, String> {
        &self.auth.headers
    }

    pub fn base_url_override(&self) -> Option<&str> {
        self.auth.base_url.as_deref()
    }

    pub fn to_quickpi_config(&self) -> quickpi::ModelConfig {
        let auth_provider = self
            .auth
            .adapter_id
            .clone()
            .or_else(|| (!self.provider_id.trim().is_empty()).then(|| self.provider_id.clone()));
        quickpi::ModelConfig {
            base_url: self.base_url.clone(),
            api_key: self.api_key.clone(),
            model: self.model_id.clone(),
            name: self.name.clone(),
            api: self.api.clone(),
            context_window: self.context_window,
            max_tokens: self.max_tokens,
            reasoning: self.reasoning,
            input: self.input.clone(),
            headers: self.headers.clone(),
            compat: self.compat.clone(),
            thinking_level_map: self.thinking_level_map.clone(),
            is_oauth: self.is_oauth(),
            auth_provider,
            auth_params: self.auth.params.clone(),
        }
    }
}

fn merge_json_objects(provider_raw: &str, model_raw: Option<&str>) -> Value {
    let mut merged = parse_json_object(provider_raw)
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(model) = model_raw.and_then(|raw| serde_json::from_str::<Value>(raw).ok()) {
        if let Some(object) = model.as_object() {
            for (key, value) in object {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(merged)
}

fn headers_from_json(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .map(|object| {
            object
                .iter()
                .filter_map(|(key, value)| value.as_str().map(|v| (key.clone(), v.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn fingerprint(model: &ResolvedModel) -> String {
    let mut hasher = Sha256::new();
    let key_hash = model
        .api_key
        .as_deref()
        .map(|key| format!("{:x}", Sha256::digest(key.as_bytes())))
        .unwrap_or_default();
    let payload = json!({
        "provider_id": model.provider_id,
        "model_row_id": model.model_row_id,
        "api": model.api,
        "base_url": model.base_url,
        "api_key": key_hash,
        "auth_type": model.auth_type,
        "auth_version": model.auth_version,
        "oauth_token_hash": model.oauth_token_hash,
        "auth_headers": model.auth.headers,
        "auth_base_url": model.auth.base_url,
        "auth_params": model.auth.params,
        "headers": model.headers,
        "compat": model.compat,
        "thinking_level_map": model.thinking_level_map,
        "reasoning": model.reasoning,
        "input": model.input,
        "context_window": model.context_window,
        "max_tokens": model.max_tokens,
    });
    hasher.update(payload.to_string().as_bytes());
    format!("{:x}", hasher.finalize())
}

async fn resolved_from_rows(
    pool: &DbPool,
    provider: LlmProviderRow,
    model: LlmModelRow,
) -> anyhow::Result<ResolvedModel> {
    resolved_from_rows_with_oauth(pool, provider, model, None).await
}

async fn resolved_from_rows_with_oauth(
    pool: &DbPool,
    provider: LlmProviderRow,
    model: LlmModelRow,
    oauth: Option<&Arc<OAuthFlowState>>,
) -> anyhow::Result<ResolvedModel> {
    let resolution = crate::llm_oauth::resolve_provider_auth_for_row(pool, &provider, oauth)
        .await
        .map_err(|(message, _)| anyhow::anyhow!(message))?;
    let api_key = resolution.api_key.clone();
    let auth_type = resolution.auth_type.clone();
    let auth_version = resolution.auth_version;
    let oauth_token_hash = resolution.oauth_token_hash.clone();
    let api = model.api.clone().unwrap_or_else(|| provider.api.clone());
    let base_url = model
        .base_url
        .clone()
        .unwrap_or_else(|| provider.base_url.clone());
    let base_url = resolution
        .base_url
        .as_deref()
        .map(|value| normalize_base_url(&api, value))
        .unwrap_or_else(|| normalize_base_url(&api, &base_url));
    let headers_value = merge_json_objects(
        &provider.headers_json,
        model.headers_json.as_deref(),
    );
    let mut headers = headers_from_json(&headers_value);
    for (name, value) in &resolution.headers {
        headers.insert(name.clone(), value.clone());
    }
    let compat_value = merge_json_objects(
        &provider.compat_json,
        model.compat_json.as_deref(),
    );
    let compat = if compat_value.as_object().map_or(false, |v| !v.is_empty()) {
        Some(compat_value)
    } else {
        None
    };
    let thinking_level_map = model
        .thinking_level_map_json
        .as_deref()
        .and_then(parse_optional_json);
    let input = serde_json::from_str::<Vec<String>>(&model.input_json)
        .unwrap_or_else(|_| vec!["text".to_string()]);
    let context_window = model.context_window.unwrap_or(32768).max(1) as u64;
    let max_tokens = model
        .max_tokens
        .unwrap_or_else(|| ((context_window / 4).max(1024)) as i64)
        .max(1) as u64;
    let name = model
        .name
        .clone()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| model.model_id.clone());
    let mut resolved = ResolvedModel {
        provider_id: provider.id,
        provider_name: provider.name,
        model_row_id: model.id,
        model_id: model.model_id,
        name,
        api,
        base_url,
        api_key,
        auth_type,
        auth_version,
        oauth_token_hash,
        auth: resolution,
        headers,
        compat,
        thinking_level_map,
        reasoning: model.reasoning,
        input,
        context_window,
        max_tokens,
        fingerprint: String::new(),
    };
    resolved.fingerprint = fingerprint(&resolved);
    Ok(resolved)
}

fn env_model() -> Option<ResolvedModel> {
    let base_url = std::env::var("LLM_BASE_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| {
            format!(
                "http://{}:{}/v1",
                CONFIG.inference_host, CONFIG.inference_port
            )
        });
    let model_id = CONFIG.llm_model.clone();
    if model_id.trim().is_empty() {
        return None;
    }
    let api_key = std::env::var("LLM_API_KEY")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let auth_type = if api_key.is_some() {
        AUTH_TYPE_API_KEY
    } else {
        AUTH_TYPE_NONE
    };
    let mut resolved = ResolvedModel {
        provider_id: "env".to_string(),
        provider_name: "Environment".to_string(),
        model_row_id: "env".to_string(),
        model_id: model_id.clone(),
        name: model_id,
        api: "openai-completions".to_string(),
        base_url: normalize_base_url("openai-completions", &base_url),
        api_key,
        auth_type: auth_type.to_string(),
        auth_version: 0,
        oauth_token_hash: None,
        auth: AuthResolution::default(),
        headers: BTreeMap::new(),
        compat: None,
        thinking_level_map: None,
        reasoning: false,
        input: vec!["text".to_string()],
        context_window: CONFIG.llm_max_seq_len as u64,
        max_tokens: ((CONFIG.llm_max_seq_len / 4).max(1024)) as u64,
        fingerprint: String::new(),
    };
    resolved.fingerprint = fingerprint(&resolved);
    Some(resolved)
}

async fn enabled_model_join(
    pool: &DbPool,
    conversation_model: Option<&str>,
) -> anyhow::Result<Option<(LlmProviderRow, LlmModelRow)>> {
    if let Some(model_id) = conversation_model {
        if let Some(model) = get_model_row(pool, model_id).await? {
            if model.is_enabled {
                if let Some(provider) = get_provider_row(pool, &model.provider_id).await? {
                    if provider.is_enabled {
                        return Ok(Some((provider, model)));
                    }
                }
            }
        }
    }

    let model: Option<LlmModelRow> = sqlx::query_as(
        "SELECT m.id, m.provider_id, m.model_id, m.name, m.api, m.base_url, m.reasoning, \
         m.input_json, m.input_limits_json, m.context_window, m.max_tokens, m.cost_input, \
         m.cost_output, m.cost_cache_read, m.cost_cache_write, m.cost_tiers_json, \
         m.headers_json, m.compat_json, m.thinking_level_map_json, m.is_enabled, m.is_default, \
         m.sort_order, m.metadata_overrides_json \
         FROM llm_models m JOIN llm_providers p ON p.id = m.provider_id \
         WHERE m.is_enabled = 1 AND p.is_enabled = 1 \
         ORDER BY m.is_default DESC, p.sort_order, m.sort_order, m.model_id LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    match model {
        Some(model) => {
            let provider = get_provider_row(pool, &model.provider_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("provider vanished"))?;
            Ok(Some((provider, model)))
        }
        None => Ok(None),
    }
}

/// Resolve the model for a conversation (or the default when `None`).
pub async fn resolve_model(
    pool: &DbPool,
    _conversation_id: Option<&str>,
) -> anyhow::Result<ResolvedSelection> {
    resolve_model_choice(pool, None).await
}

/// Resolve a model by explicit `llm_models.id` row id (or the default when
/// `None`). Used by the v3 session runtime; falls back to the `LLM_*`
/// environment model when no database model is configured.
pub async fn resolve_model_choice(
    pool: &DbPool,
    requested: Option<&str>,
) -> anyhow::Result<ResolvedSelection> {
    if let Some(requested_id) = requested {
        if let Some(model) = get_model_row(pool, requested_id).await? {
            if !model.is_enabled {
                anyhow::bail!("selected model is disabled");
            }
            let provider = get_provider_row(pool, &model.provider_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("selected model provider not found"))?;
            if !provider.is_enabled {
                anyhow::bail!("selected provider is disabled");
            }
            let row = resolved_from_rows(pool, provider, model).await?;
            return Ok(ResolvedSelection {
                model: row,
                fallback: false,
            });
        }
    }
    if let Some((provider, model)) = enabled_model_join(pool, requested).await? {
        let row = resolved_from_rows(pool, provider, model).await?;
        let fallback = requested.is_some() && Some(row.model_row_id.as_str()) != requested;
        return Ok(ResolvedSelection { model: row, fallback });
    }
    if let Some(model) = env_model() {
        return Ok(ResolvedSelection {
            model,
            fallback: requested.is_some(),
        });
    }
    anyhow::bail!("no model configured")
}

/// Resolve a model from a session's `model_change` entry (`provider` id +
/// provider model id, or an ActForce model row id), then fall back to default.
pub async fn resolve_session_model(
    pool: &DbPool,
    provider: Option<&str>,
    model_id: Option<&str>,
) -> anyhow::Result<ResolvedSelection> {
    let requested = model_id.filter(|value| !value.trim().is_empty());
    if let Some(model_id) = requested {
        // First try the model as stored in a session entry: provider + model id.
        if let Some((p, m)) = lookup_model_by_provider_and_id(pool, provider, model_id).await? {
            if !m.is_enabled {
                anyhow::bail!("selected model is disabled");
            }
            if !p.is_enabled {
                anyhow::bail!("selected provider is disabled");
            }
            let row = resolved_from_rows(pool, p, m).await?;
            return Ok(ResolvedSelection { model: row, fallback: false });
        }
        // Otherwise treat it as an ActForce llm_models row id. Only use this
        // path when the row actually exists so auth/disabled errors are
        // propagated instead of silently falling back to another provider.
        if get_model_row(pool, model_id).await?.is_some() {
            let selection = resolve_model_choice(pool, Some(model_id)).await?;
            if !selection.fallback {
                return Ok(selection);
            }
        }
    }
    // A requested model that could not be resolved silently falls back to the
    // default model; keep the flag so clients can show a warning.
    let mut selection = resolve_model_choice(pool, None).await?;
    if requested.is_some() {
        selection.fallback = true;
    }
    Ok(selection)
}

async fn lookup_model_by_provider_and_id(
    pool: &DbPool,
    provider: Option<&str>,
    model_id: &str,
) -> anyhow::Result<Option<(LlmProviderRow, LlmModelRow)>> {
    let row: Option<LlmModelRow> = if let Some(provider) = provider {
        sqlx::query_as(
            "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
             input_limits_json, context_window, max_tokens, cost_input, cost_output, \
             cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
             thinking_level_map_json, is_enabled, is_default, sort_order, metadata_overrides_json \
             FROM llm_models WHERE model_id = ? AND provider_id = ? \
             ORDER BY is_enabled DESC LIMIT 1",
        )
        .bind(model_id)
        .bind(provider)
        .fetch_optional(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
             input_limits_json, context_window, max_tokens, cost_input, cost_output, \
             cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
             thinking_level_map_json, is_enabled, is_default, sort_order, metadata_overrides_json \
             FROM llm_models WHERE model_id = ? \
             ORDER BY is_enabled DESC LIMIT 1",
        )
        .bind(model_id)
        .fetch_optional(pool)
        .await?
    };
    let Some(model) = row else { return Ok(None) };
    let Some(provider_row) = get_provider_row(pool, &model.provider_id).await? else {
        return Ok(None);
    };
    Ok(Some((provider_row, model)))
}

#[allow(unused_imports)]
pub use crate::llm_oauth::{resolve_provider_auth, AuthResolution, OAuthFlowState};
pub use crate::model_catalog::CatalogProvider as ProviderPreset;

/// Offline provider presets backed by the bundled model catalog.
///
/// No network or third-party directory is contacted; the admin can edit every
/// field after selecting one.
pub fn provider_presets() -> Vec<ProviderPreset> {
    crate::model_catalog::providers().to_vec()
}

/// Registration entry for a provider whose native OAuth adapter is available.
///
/// Section 4 populates [`registered_oauth_adapters`] with the implemented
/// adapters. An empty registry intentionally advertises API-key auth only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderOAuthAdapterRegistration {
    pub provider_id: &'static str,
    pub oauth_label: Option<&'static str>,
    pub supports_api_key: bool,
}

impl ProviderOAuthAdapterRegistration {
    pub const fn new(
        provider_id: &'static str,
        oauth_label: Option<&'static str>,
    ) -> Self {
        Self {
            provider_id,
            oauth_label,
            supports_api_key: true,
        }
    }

    pub const fn oauth_only(
        provider_id: &'static str,
        oauth_label: Option<&'static str>,
    ) -> Self {
        Self {
            provider_id,
            oauth_label,
            supports_api_key: false,
        }
    }
}

/// Implemented native Rust OAuth adapters. Only these providers advertise
/// `oauth` in `authMethods`; every other preset remains API-key only.
static REGISTERED_OAUTH_ADAPTERS: &[ProviderOAuthAdapterRegistration] = &[
    ProviderOAuthAdapterRegistration::new("anthropic", Some("Claude account")),
    ProviderOAuthAdapterRegistration::new("github-copilot", Some("GitHub Copilot")),
    ProviderOAuthAdapterRegistration::new("openai", Some("ChatGPT account")),
    ProviderOAuthAdapterRegistration::new("openrouter", Some("OpenRouter")),
    ProviderOAuthAdapterRegistration::new("xai", Some("xAI account")),
    ProviderOAuthAdapterRegistration::new("kimi-coding", Some("Kimi Code")),
    ProviderOAuthAdapterRegistration::new("meta", Some("Meta account")),
];

/// Hook for the OAuth subsystem (Section 4) to expose implemented adapters by
/// populating `REGISTERED_OAUTH_ADAPTERS`. With no registered adapter every
/// preset advertises only `["apiKey"]`.
pub fn registered_oauth_adapters() -> &'static [ProviderOAuthAdapterRegistration] {
    REGISTERED_OAUTH_ADAPTERS
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderAuthMetadata {
    pub auth_methods: Vec<&'static str>,
    pub oauth_label: Option<&'static str>,
}

pub fn provider_auth_metadata_for(
    provider_id: &str,
    adapters: &[ProviderOAuthAdapterRegistration],
) -> ProviderAuthMetadata {
    if let Some(adapter) = adapters.iter().find(|adapter| adapter.provider_id == provider_id) {
        let mut auth_methods = Vec::new();
        if adapter.supports_api_key {
            auth_methods.push("apiKey");
        }
        auth_methods.push("oauth");
        ProviderAuthMetadata {
            auth_methods,
            oauth_label: adapter.oauth_label,
        }
    } else {
        ProviderAuthMetadata {
            auth_methods: vec!["apiKey"],
            oauth_label: None,
        }
    }
}

pub fn provider_auth_metadata(provider_id: &str) -> ProviderAuthMetadata {
    provider_auth_metadata_for(provider_id, registered_oauth_adapters())
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderPresetView {
    pub id: String,
    pub name: String,
    pub api: String,
    pub base_url: String,
    pub models: Vec<crate::model_catalog::CatalogModel>,
    #[serde(rename = "authMethods")]
    pub auth_methods: Vec<&'static str>,
    #[serde(rename = "oauthLabel", skip_serializing_if = "Option::is_none")]
    pub oauth_label: Option<&'static str>,
}

pub fn provider_presets_with_auth() -> Vec<ProviderPresetView> {
    provider_presets()
        .into_iter()
        .map(|preset| {
            let metadata = provider_auth_metadata(&preset.id);
            ProviderPresetView {
                id: preset.id,
                name: preset.name,
                api: preset.api,
                base_url: preset.base_url,
                models: preset.models,
                auth_methods: metadata.auth_methods,
                oauth_label: metadata.oauth_label,
            }
        })
        .collect()
}

#[derive(Clone)]
pub struct LlmState {
    pub db_pool: DbPool,
    pub oauth: Arc<OAuthFlowState>,
    pub(crate) provider_usage_config: Option<Arc<crate::llm_usage::ProviderUsageConfig>>,
    pub(crate) local_probe_config: Option<Arc<crate::local_providers::LocalProbeConfig>>,
}

impl LlmState {
    pub fn new(db_pool: DbPool, oauth: Arc<OAuthFlowState>) -> Self {
        Self {
            db_pool,
            oauth,
            provider_usage_config: None,
            local_probe_config: None,
        }
    }

    /// Convenience constructor for tests/tools that do not share a ChatApiState.
    pub fn with_new_oauth(db_pool: DbPool) -> Self {
        let hub = Arc::new(crate::stream::StreamHub::new());
        let oauth = Arc::new(OAuthFlowState::new(db_pool.clone(), hub));
        Self::new(db_pool, oauth)
    }

    pub(crate) fn with_provider_usage_config(
        mut self,
        config: crate::llm_usage::ProviderUsageConfig,
    ) -> Self {
        self.provider_usage_config = Some(Arc::new(config));
        self
    }

    pub(crate) fn with_local_probe_config(
        mut self,
        config: crate::local_providers::LocalProbeConfig,
    ) -> Self {
        self.local_probe_config = Some(Arc::new(config));
        self
    }
}

pub fn router() -> Router<LlmState> {
    Router::new()
        .route("/provider-presets", get(provider_presets_handler))
        .route("/model-catalog/search", get(model_catalog_search_handler))
        .route("/providers", get(list_providers_handler).post(create_provider_handler))
        .route("/providers/discover", post(discover_providers_handler))
        .route("/providers/connect", post(connect_provider_handler))
        .route("/oauth/{provider}/start", post(oauth_start_handler))
        .route("/oauth/{flowId}/reply", post(oauth_reply_handler))
        .route("/oauth/{flowId}/cancel", post(oauth_cancel_handler))
        .route("/providers/{id}/oauth", axum::routing::delete(provider_oauth_logout_handler))
        .route(
            "/providers/{id}",
            patch(update_provider_handler).delete(delete_provider_handler),
        )
        .route("/providers/{id}/models", get(list_provider_models_handler).post(create_model_handler))
        .route("/providers/{id}/models/import", post(import_models_handler))
        .route("/providers/{id}/test", post(test_provider_handler))
        .route("/providers/{id}/discover", post(discover_models_handler))
        .route("/models/refresh", post(refresh_models_handler))
        .route("/provider-usage/query", post(provider_usage_query_handler))
        .route("/local-providers/probe", post(local_providers_probe_handler))
        .route("/models/batch", post(batch_models_handler))
        .route("/models/{id}", patch(update_model_handler).delete(delete_model_handler))
        .route("/models/{id}/test", post(test_model_handler))
        .route("/models/{id}/default", post(set_default_handler))
        .route("/catalog", get(catalog_handler))
}

fn oauth_flow_error(error: OAuthFlowError) -> (StatusCode, Json<Value>) {
    api_error(error.status(), error.message())
}

async fn oauth_start_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(provider): Path<String>,
) -> ApiResult<Json<Value>> {
    let claims = require_admin(&headers)?;
    let started = state
        .oauth
        .start_flow(&provider, &claims.sub)
        .await
        .map_err(oauth_flow_error)?;
    Ok(Json(json!({
        "flowId": started.flow_id,
        "channel": started.channel,
    })))
}

async fn oauth_reply_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(flow_id): Path<String>,
    Json(input): Json<OAuthReplyRequest>,
) -> ApiResult<Json<Value>> {
    let claims = require_admin(&headers)?;
    state
        .oauth
        .reply_flow(&flow_id, &claims.sub, input)
        .await
        .map_err(oauth_flow_error)?;
    Ok(Json(json!({ "ok": true, "flowId": flow_id })))
}

async fn oauth_cancel_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(flow_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let claims = require_admin(&headers)?;
    state
        .oauth
        .cancel_flow(&flow_id, &claims.sub)
        .map_err(oauth_flow_error)?;
    Ok(Json(json!({ "status": "cancelled", "flowId": flow_id })))
}

async fn provider_oauth_logout_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<ProviderView>> {
    require_admin(&headers)?;
    let removed = delete_provider_oauth_credential(&state.db_pool, &id)
        .await
        .map_err(internal_error)?;
    if !removed {
        return Err(api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND));
    }
    let _ = invalidate_provider_refresh(&state.db_pool, &id).await;
    invalidate_llm_cache_for_pool(&state.db_pool);
    load_provider_view(&state.db_pool, &id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))
        .map(Json)
}

async fn provider_presets_handler(headers: HeaderMap) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    Ok(Json(json!({ "presets": provider_presets_with_auth() })))
}

fn no_store_json_response(value: Value) -> Response {
    (
        [(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        )],
        Json(value),
    )
        .into_response()
}

async fn provider_usage_query_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Json(input): Json<crate::llm_usage::ProviderUsageQueryRequest>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    require_admin(&headers)?;
    let config = state
        .provider_usage_config
        .as_deref()
        .cloned()
        .unwrap_or_else(crate::llm_usage::ProviderUsageConfig::default_official);
    let provider_id = input.provider_id.unwrap_or_default();
    let value = crate::llm_usage::query_provider_usage(
        &state.db_pool,
        &state.oauth,
        &provider_id,
        &config,
    )
    .await?;
    Ok(no_store_json_response(value))
}

async fn local_providers_probe_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, Json<Value>)> {
    require_admin(&headers)?;
    let config = state
        .local_probe_config
        .as_deref()
        .cloned()
        .unwrap_or_else(crate::local_providers::LocalProbeConfig::default_config);
    let response = crate::local_providers::probe_with_config(&config).await;
    let value = serde_json::to_value(&response).map_err(internal_error)?;
    Ok(no_store_json_response(value))
}

#[derive(Debug, Deserialize)]
struct ModelCatalogSearchQuery {
    q: Option<String>,
    provider: Option<String>,
    base_url: Option<String>,
    limit: Option<usize>,
}

async fn model_catalog_search_handler(
    headers: HeaderMap,
    Query(query): Query<ModelCatalogSearchQuery>,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    let entries = crate::model_catalog::search(
        query.q.as_deref().unwrap_or(""),
        query.provider.as_deref(),
        query.base_url.as_deref().unwrap_or(""),
        query.limit.unwrap_or(50),
    );
    Ok(Json(json!({ "entries": entries })))
}

async fn list_providers_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    let providers = list_providers(&state.db_pool, true)
        .await
        .map_err(internal_error)?;
    Ok(Json(json!({ "providers": providers })))
}

async fn create_provider_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Json(input): Json<ProviderCreate>,
) -> ApiResult<Json<ProviderView>> {
    let claims = require_admin(&headers)?;
    let provider = create_provider(&state.db_pool, input, &claims.sub).await?;
    Ok(Json(provider))
}

async fn update_provider_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ProviderUpdate>,
) -> ApiResult<Json<ProviderView>> {
    let claims = require_admin(&headers)?;
    let provider = update_provider(&state.db_pool, &id, input, &claims.sub).await?;
    Ok(Json(provider))
}

async fn delete_provider_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    delete_provider(&state.db_pool, &id).await?;
    Ok(Json(json!({ "status": "ok" })))
}

async fn list_provider_models_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    get_provider_row(&state.db_pool, &id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))?;
    let models = provider_models(&state.db_pool, &id)
        .await
        .map_err(internal_error)?;
    Ok(Json(json!({ "models": models })))
}

async fn create_model_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ModelCreate>,
) -> ApiResult<Json<ModelView>> {
    let claims = require_admin(&headers)?;
    let model = create_model(&state.db_pool, &id, input, &claims.sub).await?;
    Ok(Json(model))
}

async fn update_model_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ModelUpdate>,
) -> ApiResult<Json<ModelView>> {
    let claims = require_admin(&headers)?;
    let model = update_model(&state.db_pool, &id, input, &claims.sub).await?;
    Ok(Json(model))
}

async fn delete_model_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    delete_model(&state.db_pool, &id).await?;
    Ok(Json(json!({ "status": "ok" })))
}

async fn set_default_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<ModelView>> {
    require_admin(&headers)?;
    let model = set_default_model(&state.db_pool, &id).await?;
    Ok(Json(model))
}

#[derive(Debug, Deserialize, Default)]
pub struct RefreshModelsRequest {
    #[serde(default, alias = "providerId", alias = "provider_id")]
    pub provider: Option<String>,
    #[serde(default)]
    pub stale: Option<bool>,
    #[serde(default)]
    pub force: Option<bool>,
}

async fn refresh_models_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Json(input): Json<RefreshModelsRequest>,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    let provider = input
        .provider
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let stale = input.stale.unwrap_or(false);
    if let Some(provider_id) = provider.as_deref() {
        get_provider_row(&state.db_pool, provider_id)
            .await
            .map_err(internal_error)?
            .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))?;
    } else if !stale {
        return Err(field_validation_error(
            "provider",
            "provider is required unless stale is true",
        ));
    }
    let force = input.force.unwrap_or(false) || !stale;
    let response = crate::llm_refresh::refresh_request(
        &state.db_pool,
        provider.as_deref(),
        stale,
        force,
    )
    .await;
    Ok(Json(response))
}

#[derive(Debug, Deserialize)]
pub struct BatchModelEnable {
    pub ids: Option<Vec<String>>,
    pub provider_id: Option<String>,
    pub is_enabled: bool,
}

async fn batch_models_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Json(input): Json<BatchModelEnable>,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    let ids = input
        .ids
        .filter(|ids| !ids.is_empty());
    if ids.is_none() && input.provider_id.is_none() {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "ids or provider_id is required",
        ));
    }
    let provider_filter = input.provider_id.clone();
    let mut tx = state.db_pool.begin().await.map_err(internal_error)?;
    let mut updated = 0u64;
    if let Some(provider_id) = input.provider_id {
        let result = sqlx::query(
            "UPDATE llm_models SET is_enabled = ?, \
             is_default = CASE WHEN ? = 0 THEN 0 ELSE is_default END, \
             updated_at = CURRENT_TIMESTAMP WHERE provider_id = ?",
        )
        .bind(input.is_enabled)
        .bind(input.is_enabled)
        .bind(&provider_id)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;
        updated = result.rows_affected();
    } else if let Some(ids) = ids {
        for id in ids {
            let result = sqlx::query(
                "UPDATE llm_models SET is_enabled = ?, \
                 is_default = CASE WHEN ? = 0 THEN 0 ELSE is_default END, \
                 updated_at = CURRENT_TIMESTAMP WHERE id = ?",
            )
            .bind(input.is_enabled)
            .bind(input.is_enabled)
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
            updated += result.rows_affected();
        }
    }
    tx.commit().await.map_err(internal_error)?;
    if let Some(provider_id) = provider_filter {
        let _ = invalidate_provider_refresh(&state.db_pool, &provider_id).await;
    } else {
        let _ = invalidate_all_provider_refresh(&state.db_pool).await;
    }
    invalidate_llm_cache_for_pool(&state.db_pool);
    Ok(Json(json!({ "updated": updated })))
}

async fn catalog_handler(
    State(state): State<LlmState>,
) -> ApiResult<Json<CatalogResponse>> {
    let catalog = catalog(&state.db_pool).await.map_err(internal_error)?;
    Ok(Json(catalog))
}

#[derive(Debug, Deserialize)]
pub struct ImportModelsRequest {
    pub models: Vec<ImportModel>,
}

#[derive(Debug, Deserialize)]
pub struct ImportModel {
    pub model_id: String,
    pub name: Option<String>,
    pub api: Option<String>,
    pub base_url: Option<String>,
    pub reasoning: Option<bool>,
    pub input: Option<Vec<String>>,
    pub input_limits: Option<Value>,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    pub cost: Option<CostInput>,
    pub cost_tiers: Option<Value>,
    pub headers: Option<Value>,
    pub compat: Option<Value>,
    pub thinking_level_map: Option<Value>,
}

async fn import_models_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ImportModelsRequest>,
) -> ApiResult<Json<Value>> {
    let claims = require_admin(&headers)?;
    get_provider_row(&state.db_pool, &id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))?;
    let mut added = 0usize;
    for item in input.models {
        if item.model_id.trim().is_empty() {
            continue;
        }
        let create = ModelCreate {
            model_id: item.model_id,
            name: item.name,
            api: item.api,
            base_url: item.base_url,
            reasoning: item.reasoning,
            input: item.input,
            input_limits: item.input_limits,
            context_window: item.context_window,
            max_tokens: item.max_tokens,
            cost: item.cost,
            cost_tiers: item.cost_tiers,
            headers: item.headers,
            compat: item.compat,
            thinking_level_map: item.thinking_level_map,
            is_enabled: Some(true),
            sort_order: None,
        };
        match create_model(&state.db_pool, &id, create, &claims.sub).await {
            Ok(_) => added += 1,
            Err((status, _)) if status == StatusCode::CONFLICT => {}
            Err(error) => return Err(error),
        }
    }
    let _ = invalidate_provider_refresh(&state.db_pool, &id).await;
    invalidate_llm_cache_for_pool(&state.db_pool);
    Ok(Json(json!({ "added": added })))
}

async fn test_provider_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    let provider = get_provider_row(&state.db_pool, &id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))?;
    let started = std::time::Instant::now();
    match fetch_provider_models_with_timeout_oauth(
        &state.db_pool,
        &provider,
        Some(&state.oauth),
        DEFAULT_DISCOVERY_TIMEOUT,
    )
    .await
    {
        Ok((status, body)) => {
            if !status.is_success() {
                return Ok(Json(json!({
                    "ok": false,
                    "status": status.as_u16(),
                    "latency_ms": started.elapsed().as_millis(),
                    "error": format!("upstream returned HTTP {}", status.as_u16()),
                })));
            }
            let count = parse_discovered_models(&body).len();
            Ok(Json(json!({
                "ok": true,
                "status": status.as_u16(),
                "latency_ms": started.elapsed().as_millis(),
                "model_count": count,
            })))
        }
        Err((error, _reauth)) => Ok(Json(json!({
            "ok": false,
            "latency_ms": started.elapsed().as_millis(),
            "error": error,
        }))),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct DiscoveredCost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,
    #[serde(rename = "cacheRead", skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(rename = "cacheWrite", skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

impl DiscoveredCost {
    fn any(&self) -> bool {
        self.input.is_some()
            || self.output.is_some()
            || self.cache_read.is_some()
            || self.cache_write.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct DiscoveredModel {
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level_map: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<DiscoveredCost>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_tiers: Option<Value>,
}

const DISCOVERY_CONTEXT_FIELDS: &[&str] = &[
    "context_length",
    "contextLength",
    "context_window",
    "contextWindow",
    "max_model_len",
    "max_input_tokens",
    "inputTokenLimit",
];
const DISCOVERY_CONTEXT_POINTERS: &[&str] = &[
    "/limit/context",
    "/limits/context",
    "/limits/context_window",
    "/model/context_window",
    "/top_provider/context_length",
];
const DISCOVERY_MAX_TOKENS_FIELDS: &[&str] = &[
    "max_output_tokens",
    "maxOutputTokens",
    "max_completion_tokens",
    "outputTokenLimit",
    "max_tokens",
    "maxTokens",
];
const DISCOVERY_MAX_TOKENS_POINTERS: &[&str] = &[
    "/limit/output",
    "/limit/max_tokens",
    "/limits/output",
    "/limits/max_output_tokens",
    "/model/max_output_tokens",
    "/top_provider/max_completion_tokens",
];
const DISCOVERY_REASONING_FIELDS: &[&str] = &[
    "supports_reasoning",
    "supportsReasoning",
    "reasoning",
    "thinking",
];
const DISCOVERY_EFFORT_LEVELS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];
const DISCOVERY_EFFORT_POINTERS: &[&str] = &[
    "/capabilities/reasoning/effort",
    "/capabilities/reasoning/efforts",
    "/effort/supported_levels",
    "/effort/supportedLevels",
    "/reasoning/efforts",
];
const MAX_DISCOVERED_MODELS: usize = 1000;
const NON_CHAT_TYPES: &[&str] = &[
    "embedding",
    "image",
    "audio",
    "video",
    "tts",
    "rerank",
    "moderation",
    "decision",
];

fn clean_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn positive_integer_value(raw: &Value) -> Option<i64> {
    let number = if let Some(value) = raw.as_i64() {
        Some(value)
    } else if let Some(value) = raw.as_u64() {
        i64::try_from(value).ok()
    } else {
        raw.as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty() && value.chars().all(|ch| ch.is_ascii_digit()))
            .and_then(|value| value.parse::<i64>().ok())
    };
    number.filter(|value| *value > 0)
}

fn first_positive_integer(item: &Value, fields: &[&str], pointers: &[&str]) -> Option<i64> {
    for field in fields {
        if let Some(value) = item.get(*field).and_then(positive_integer_value) {
            return Some(value);
        }
    }
    for pointer in pointers {
        if let Some(value) = item.pointer(pointer).and_then(positive_integer_value) {
            return Some(value);
        }
    }
    None
}

fn optional_number(value: Option<&Value>) -> Option<f64> {
    let number = match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    (number.is_finite() && number >= 0.0).then_some(number)
}

fn first_number(item: &Value, pointers: &[&str]) -> Option<f64> {
    pointers
        .iter()
        .find_map(|pointer| optional_number(item.pointer(pointer)))
}

fn discovery_input(item: &Value) -> Option<Vec<String>> {
    let mut raw_modalities: Vec<String> = Vec::new();
    let array = [
        "/modalities/input",
        "/input_modalities",
        "/architecture/input_modalities",
        "/input",
    ]
    .iter()
    .find_map(|pointer| item.pointer(pointer).and_then(Value::as_array));
    if let Some(list) = array {
        for entry in list {
            if let Some(value) = entry.as_str() {
                raw_modalities.push(value.to_string());
            }
        }
    } else {
        for pointer in [
            "/modality",
            "/input_modality",
            "/architecture/modality",
            "/modalities/input",
        ] {
            if let Some(value) = item.pointer(pointer).and_then(Value::as_str) {
                let input_part = value.split("->").next().unwrap_or(value);
                for token in input_part.split(|ch: char| !ch.is_ascii_alphanumeric()) {
                    if !token.is_empty() {
                        raw_modalities.push(token.to_string());
                    }
                }
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    for value in raw_modalities {
        let value = value.trim().to_ascii_lowercase();
        let normalized = if value.starts_with("text") {
            Some("text")
        } else if value.starts_with("image") {
            Some("image")
        } else {
            None
        };
        let Some(normalized) = normalized else { continue };
        if !out.iter().any(|existing| existing == normalized) {
            out.push(normalized.to_string());
        }
    }
    (!out.is_empty()).then_some(out)
}

fn discovery_effort_list(item: &Value) -> Option<&Vec<Value>> {
    let top = item
        .get("supported_efforts")
        .or_else(|| item.get("supportedEfforts"))
        .or_else(|| item.get("reasoning_levels"))
        .or_else(|| item.get("reasoning_efforts"))
        .and_then(Value::as_array);
    if top.is_some() {
        return top;
    }
    for pointer in DISCOVERY_EFFORT_POINTERS {
        if let Some(value) = item.pointer(pointer) {
            if let Some(list) = value.as_array() {
                return Some(list);
            }
            if let Some(list) = value
                .get("supported_levels")
                .or_else(|| value.get("supportedLevels"))
                .or_else(|| value.get("levels"))
                .and_then(Value::as_array)
            {
                return Some(list);
            }
        }
    }
    item.get("effort").and_then(Value::as_object).and_then(|effort| {
        effort
            .get("supported_levels")
            .or_else(|| effort.get("supportedLevels"))
            .and_then(Value::as_array)
    })
}

fn discovery_thinking_level_map(item: &Value) -> Option<Value> {
    let list = discovery_effort_list(item)?;
    let advertised: std::collections::HashSet<String> = list
        .iter()
        .filter_map(Value::as_str)
        .map(|value| value.trim().to_ascii_lowercase())
        .collect();
    if !DISCOVERY_EFFORT_LEVELS
        .iter()
        .any(|level| advertised.contains(*level))
    {
        return None;
    }
    let mut map = Map::new();
    for level in DISCOVERY_EFFORT_LEVELS {
        if !advertised.contains(*level) {
            map.insert((*level).to_string(), Value::Null);
        } else if *level == "xhigh" || *level == "max" {
            map.insert((*level).to_string(), Value::String((*level).to_string()));
        }
    }
    Some(Value::Object(map))
}

fn reasoning_object_enabled(value: &Value) -> bool {
    if value.as_bool() == Some(true) {
        return true;
    }
    if let Some(object) = value.as_object() {
        return object.get("supported").and_then(Value::as_bool) == Some(true)
            || object.get("enabled").and_then(Value::as_bool) == Some(true)
            || object.get("effort").is_some();
    }
    false
}

fn discovery_reasoning(item: &Value) -> Option<bool> {
    if DISCOVERY_REASONING_FIELDS
        .iter()
        .any(|field| item.get(*field).and_then(Value::as_bool) == Some(true))
    {
        return Some(true);
    }
    for field in ["reasoning", "thinking"] {
        if item.get(field).is_some_and(reasoning_object_enabled) {
            return Some(true);
        }
    }
    if item
        .pointer("/capabilities/reasoning")
        .is_some_and(reasoning_object_enabled)
    {
        return Some(true);
    }
    if let Some(parameters) = item.get("supported_parameters").and_then(Value::as_array) {
        if parameters
            .iter()
            .filter_map(Value::as_str)
            .any(|parameter| parameter.eq_ignore_ascii_case("reasoning"))
        {
            return Some(true);
        }
    }
    None
}

fn discovery_cost_field(item: &Value, pointers: &[&str]) -> Option<f64> {
    first_number(item, pointers)
}

fn discovery_cost(item: &Value) -> Option<DiscoveredCost> {
    let input = discovery_cost_field(
        item,
        &[
            "/cost/text/input/price",
            "/cost/text/input",
            "/cost/input/price",
            "/cost/input",
            "/cost/prompt",
            "/cost/inputCost",
            "/cost/input_cost",
            "/pricing/prompt",
            "/pricing/input",
            "/pricing/input_price",
            "/cost_input",
            "/costInput",
            "/input_cost",
            "/inputCost",
            "/input_price",
            "/inputPrice",
            "/prompt_cost",
            "/promptCost",
        ],
    );
    let output = discovery_cost_field(
        item,
        &[
            "/cost/text/output/price",
            "/cost/text/output",
            "/cost/output/price",
            "/cost/output",
            "/cost/completion",
            "/cost/outputCost",
            "/cost/output_cost",
            "/pricing/completion",
            "/pricing/output",
            "/pricing/output_price",
            "/cost_output",
            "/costOutput",
            "/output_cost",
            "/outputCost",
            "/output_price",
            "/outputPrice",
            "/completion_cost",
            "/completionCost",
        ],
    );
    let cache_read = discovery_cost_field(
        item,
        &[
            "/cost/text/input/cache/read",
            "/cost/text/cache/read",
            "/cost/input/cache/read",
            "/cost/cache/read",
            "/cost/cache_read",
            "/cost/cacheRead",
            "/cost/input_cache_read",
            "/pricing/input_cache_read",
            "/pricing/cache_read",
            "/pricing/cacheRead",
            "/cost_cache_read",
            "/cache_read_cost",
            "/cacheReadCost",
            "/cache_read",
            "/cacheRead",
        ],
    );
    let cache_write = discovery_cost_field(
        item,
        &[
            "/cost/text/input/cache/write",
            "/cost/text/cache/write",
            "/cost/input/cache/write",
            "/cost/cache/write",
            "/cost/cache_write",
            "/cost/cacheWrite",
            "/cost/input_cache_write",
            "/pricing/input_cache_write",
            "/pricing/cache_write",
            "/pricing/cacheWrite",
            "/cost_cache_write",
            "/cache_write_cost",
            "/cacheWriteCost",
            "/cache_write",
            "/cacheWrite",
        ],
    );
    let cost = DiscoveredCost {
        input,
        output,
        cache_read,
        cache_write,
    };
    cost.any().then_some(cost)
}

fn discovery_cost_tiers(item: &Value) -> Option<Value> {
    for pointer in [
        "/cost_tiers",
        "/costTiers",
        "/cost/tiers",
        "/pricing/tiers",
        "/tiers",
    ] {
        if let Some(value) = item.pointer(pointer) {
            match value {
                Value::Array(items) if !items.is_empty() => return Some(value.clone()),
                Value::Object(map) if !map.is_empty() => return Some(value.clone()),
                _ => {}
            }
        }
    }
    None
}

fn is_non_chat_type_value(value: &Value) -> bool {
    fn matches_text(text: &str) -> bool {
        let normalized = text.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return false;
        }
        let tokens: Vec<&str> = normalized
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|token| !token.is_empty())
            .collect();
        NON_CHAT_TYPES.iter().any(|kind| {
            normalized == *kind
                || tokens.contains(kind)
                || normalized.starts_with(&format!("{kind}-"))
                || normalized.ends_with(&format!("-{kind}"))
        })
    }
    match value {
        Value::String(text) => matches_text(text),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .any(matches_text),
        _ => false,
    }
}

fn is_non_chat_model(value: &Value, model_id: &str) -> bool {
    for field in [
        "type",
        "model_type",
        "modelType",
        "task",
        "kind",
        "category",
        "capability",
    ] {
        if let Some(raw) = value.get(field) {
            if is_non_chat_type_value(raw) {
                return true;
            }
        }
    }
    const NON_CHAT_ID_MARKERS: &[&str] = &[
        "embedding",
        "embed-",
        "tts",
        "whisper",
        "dall-e",
        "moderation",
        "rerank",
        "transcribe",
        "realtime",
        "sora",
        "veo",
    ];
    let lower = model_id.trim().to_ascii_lowercase();
    if NON_CHAT_ID_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return true;
    }
    let tokens: Vec<&str> = lower
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    NON_CHAT_TYPES
        .iter()
        .any(|kind| tokens.contains(kind))
}

fn discovery_capabilities(
    item: &Value,
) -> (
    Option<bool>,
    Option<Vec<String>>,
    Option<i64>,
    Option<i64>,
    Option<Value>,
    Option<DiscoveredCost>,
    Option<Value>,
) {
    let reasoning = discovery_reasoning(item);
    let thinking_level_map = if reasoning.is_some() {
        discovery_thinking_level_map(item)
    } else {
        None
    };
    (
        reasoning,
        discovery_input(item),
        first_positive_integer(item, DISCOVERY_CONTEXT_FIELDS, DISCOVERY_CONTEXT_POINTERS),
        first_positive_integer(item, DISCOVERY_MAX_TOKENS_FIELDS, DISCOVERY_MAX_TOKENS_POINTERS),
        thinking_level_map,
        discovery_cost(item),
        discovery_cost_tiers(item),
    )
}

fn discovery_model_from_value(value: &Value) -> Option<DiscoveredModel> {
    if let Some(id) = value.as_str() {
        let id = id.trim();
        if id.is_empty() || is_non_chat_model(value, id) {
            return None;
        }
        return Some(DiscoveredModel {
            model_id: id.to_string(),
            name: None,
            reasoning: None,
            input: None,
            context_window: None,
            max_tokens: None,
            thinking_level_map: None,
            cost: None,
            cost_tiers: None,
        });
    }
    let item = value.as_object()?;
    let raw_id = clean_str(item.get("id"))
        .or_else(|| clean_str(item.get("model")))
        .or_else(|| clean_str(item.get("name")))?;
    let model_id = raw_id.strip_prefix("models/").unwrap_or(&raw_id).to_string();
    if model_id.is_empty() || is_non_chat_model(value, &model_id) {
        return None;
    }
    let name = clean_str(item.get("display_name"))
        .or_else(|| clean_str(item.get("displayName")))
        .or_else(|| {
            if item.contains_key("id") || item.contains_key("model") {
                clean_str(item.get("name"))
            } else {
                None
            }
        })
        .filter(|name| name != &model_id);
    let (
        reasoning,
        input,
        context_window,
        max_tokens,
        thinking_level_map,
        cost,
        cost_tiers,
    ) = discovery_capabilities(value);
    Some(DiscoveredModel {
        model_id,
        name,
        reasoning,
        input,
        context_window,
        max_tokens,
        thinking_level_map,
        cost,
        cost_tiers,
    })
}

pub(crate) fn parse_discovered_models(body: &str) -> Vec<DiscoveredModel> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let items: Vec<Value> = if let Some(items) = value.as_array() {
        items.clone()
    } else if let Some(object) = value.as_object() {
        let mut found = Vec::new();
        for key in ["data", "models", "results", "items"] {
            match object.get(key) {
                Some(Value::Array(items)) => {
                    found = items.clone();
                    break;
                }
                Some(Value::Object(map)) => {
                    found = map.values().cloned().collect();
                    break;
                }
                _ => {}
            }
        }
        found
    } else {
        Vec::new()
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let Some(model) = discovery_model_from_value(&item) else { continue };
        if !seen.insert(model.model_id.clone()) {
            continue;
        }
        out.push(model);
        if out.len() >= MAX_DISCOVERED_MODELS {
            break;
        }
    }
    out.sort_by(|a, b| {
        let left = a.name.as_deref().unwrap_or(&a.model_id).to_ascii_lowercase();
        let right = b.name.as_deref().unwrap_or(&b.model_id).to_ascii_lowercase();
        left.cmp(&right).then_with(|| a.model_id.cmp(&b.model_id))
    });
    out
}

async fn discover_models_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    let provider = get_provider_row(&state.db_pool, &id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))?;
    let (status, body) = fetch_provider_models_with_timeout_oauth(
        &state.db_pool,
        &provider,
        Some(&state.oauth),
        DEFAULT_DISCOVERY_TIMEOUT,
    )
    .await
    .map_err(|(error, _reauth)| upstream_error(error))?;
    if !status.is_success() {
        return Err(upstream_error(format!(
            "upstream returned HTTP {}",
            status.as_u16()
        )));
    }
    let existing: Vec<(String,)> =
        sqlx::query_as("SELECT model_id FROM llm_models WHERE provider_id = ?")
            .bind(&id)
            .fetch_all(&state.db_pool)
            .await
            .map_err(internal_error)?;
    let existing: std::collections::HashSet<String> =
        existing.into_iter().map(|(id,)| id).collect();
    let models: Vec<Value> = parse_discovered_models(&body)
        .into_iter()
        .map(|model| {
            let mut value = serde_json::to_value(&model).unwrap_or_else(|_| json!({}));
            if let Some(object) = value.as_object_mut() {
                object.insert(
                    "already_added".to_string(),
                    Value::Bool(existing.contains(&model.model_id)),
                );
            }
            value
        })
        .collect();
    let _ = invalidate_provider_refresh(&state.db_pool, &id).await;
    invalidate_llm_cache_for_pool(&state.db_pool);
    Ok(Json(json!({
        "endpoint": models_endpoint(&provider.api, &provider.base_url),
        "models": models,
    })))
}

async fn test_model_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    let model = get_model_row(&state.db_pool, &id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, MODEL_NOT_FOUND))?;
    let provider = get_provider_row(&state.db_pool, &model.provider_id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))?;
    let resolved = resolved_from_rows_with_oauth(&state.db_pool, provider, model, Some(&state.oauth))
        .await
        .map_err(|error| api_error(StatusCode::BAD_REQUEST, error.to_string()))?;
    let started = std::time::Instant::now();
    let result = test_chat_request(&resolved).await;
    match result {
        Ok(status) => Ok(Json(json!({
            "ok": status.is_success(),
            "status": status.as_u16(),
            "latency_ms": started.elapsed().as_millis(),
            "error": if status.is_success() { None } else { Some(format!("upstream returned HTTP {}", status.as_u16())) },
        }))),
        Err(error) => Ok(Json(json!({
            "ok": false,
            "latency_ms": started.elapsed().as_millis(),
            "error": error,
        }))),
    }
}

async fn test_chat_request(model: &ResolvedModel) -> Result<reqwest::StatusCode, String> {
    let url = messages_endpoint(&model.api, &model.base_url);
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(key) = model.api_key.as_deref() {
        headers.insert(
            reqwest::header::AUTHORIZATION,
            reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|error| error.to_string())?,
        );
        headers.insert(
            reqwest::header::HeaderName::from_static("x-api-key"),
            reqwest::header::HeaderValue::from_str(key).map_err(|error| error.to_string())?,
        );
    }
    for (name, value) in &model.headers {
        if let (Ok(name), Ok(value)) = (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(value),
        ) {
            headers.insert(name, value);
        }
    }
    if model.api == "anthropic-messages" {
        headers.insert(
            reqwest::header::HeaderName::from_static("anthropic-version"),
            reqwest::header::HeaderValue::from_static("2023-06-01"),
        );
    }
    let body = match model.api.as_str() {
        "anthropic-messages" => json!({
            "model": &model.model_id,
            "max_tokens": 1,
            "messages": [{ "role": "user", "content": "ping" }],
        }),
        "openai-responses" => json!({
            "model": &model.model_id,
            "input": "ping",
            "max_output_tokens": 1,
        }),
        _ => json!({
            "model": &model.model_id,
            "messages": [{ "role": "user", "content": "ping" }],
            "max_tokens": 1,
            "stream": false,
        }),
    };
    let response = http_client_with_timeout(Duration::from_secs(10))
        .post(url)
        .headers(headers)
        .json(&body)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    Ok(response.status())
}

pub(crate) const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_DISCOVERY_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverProviderRequest {
    #[serde(default, alias = "provider_name")]
    pub provider_name: Option<String>,
    #[serde(default, alias = "base_url")]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api: Option<String>,
    #[serde(default, alias = "api_key")]
    pub api_key: Option<String>,
    #[serde(default)]
    pub headers: Option<Value>,
    #[serde(default, alias = "provider_id")]
    pub provider_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectModelInput {
    #[serde(default, alias = "model_id")]
    pub model_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub api: Option<String>,
    #[serde(default, alias = "base_url")]
    pub base_url: Option<String>,
    #[serde(default)]
    pub reasoning: Option<bool>,
    #[serde(default)]
    pub input: Option<Vec<String>>,
    #[serde(default, alias = "input_limits")]
    pub input_limits: Option<Value>,
    #[serde(default, alias = "context_window")]
    pub context_window: Option<i64>,
    #[serde(default, alias = "max_tokens")]
    pub max_tokens: Option<i64>,
    #[serde(default)]
    pub cost: Option<CostInput>,
    #[serde(default, alias = "cost_tiers")]
    pub cost_tiers: Option<Value>,
    #[serde(default)]
    pub headers: Option<Value>,
    #[serde(default)]
    pub compat: Option<Value>,
    #[serde(default, alias = "thinking_level_map")]
    pub thinking_level_map: Option<Value>,
    #[serde(default, alias = "is_enabled")]
    pub is_enabled: Option<bool>,
    #[serde(default, alias = "sort_order")]
    pub sort_order: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectRequest {
    #[serde(default)]
    pub intent: Option<String>,
    #[serde(default, alias = "provider_id")]
    pub provider_id: Option<String>,
    #[serde(default, alias = "provider_name")]
    pub provider_name: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub api: Option<String>,
    #[serde(default, alias = "base_url")]
    pub base_url: Option<String>,
    #[serde(default)]
    pub auth: Option<Value>,
    #[serde(default)]
    pub models: Option<Vec<ConnectModelInput>>,
    #[serde(default)]
    pub baseline: Option<String>,
    #[serde(default)]
    pub headers: Option<Value>,
    #[serde(default)]
    pub compat: Option<Value>,
    #[serde(default)]
    pub discover: Option<bool>,
}

#[derive(Debug, Clone)]
enum ConnectAuth {
    ApiKey(Option<String>),
    OAuth,
    None,
}

fn auth_required_error(message: impl Into<String>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "auth_required", "detail": message.into() })),
    )
}

fn upstream_error(message: impl Into<String>) -> (StatusCode, Json<Value>) {
    let message = message.into();
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({ "error": "upstream_error", "detail": message })),
    )
}

pub(crate) fn sanitize_error_message(message: &str, secrets: &[String]) -> String {
    let mut out = message.to_string();
    for secret in secrets {
        let secret = secret.trim();
        if !secret.is_empty() {
            out = out.replace(secret, "***");
        }
    }
    let tokens: Vec<&str> = out.split_whitespace().collect();
    let mut masked: Vec<String> = Vec::with_capacity(tokens.len());
    let mut mask_next = false;
    for token in tokens {
        if mask_next {
            masked.push("***".to_string());
            mask_next = false;
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if lower == "bearer" {
            masked.push(token.to_string());
            mask_next = true;
        } else if (lower.contains("password")
            || lower.contains("passwd")
            || lower.contains("secret")
            || lower.contains("token")
            || lower.contains("api_key")
            || lower.contains("apikey"))
            && token.contains('=')
        {
            let key = token.split('=').next().unwrap_or_default();
            masked.push(format!("{key}=***"));
        } else {
            masked.push(token.to_string());
        }
    }
    let joined = masked.join(" ");
    if joined.chars().count() > 300 {
        joined.chars().take(300).collect::<String>() + "…"
    } else {
        joined
    }
}

fn validate_headers_value(
    value: Option<&Value>,
    field: &str,
) -> ApiResult<Option<Value>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => {
            for (key, value) in map {
                if key.trim().is_empty() || !value.is_string() {
                    return Err(field_validation_error(
                        field,
                        format!("{field} must be an object with string values"),
                    ));
                }
            }
            Ok(Some(Value::Object(map.clone())))
        }
        Some(_) => Err(field_validation_error(
            field,
            format!("{field} must be an object"),
        )),
    }
}

fn validate_compat_value(value: Option<&Value>) -> ApiResult<Option<Value>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(_)) => Ok(value.cloned()),
        Some(_) => Err(field_validation_error(
            "compat",
            "compat must be an object",
        )),
    }
}

fn parse_connect_auth(value: Option<&Value>) -> ApiResult<Option<ConnectAuth>> {
    let Some(value) = value else { return Ok(None) };
    if value.is_null() {
        return Ok(None);
    }
    let Some(object) = value.as_object() else {
        return Err(field_validation_error("auth", "auth must be an object"));
    };
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| field_validation_error("auth.method", "auth.method is required"))?;
    let api_key_value = object.get("apiKey").or_else(|| object.get("api_key"));
    let api_key = match api_key_value {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => {
            return Err(field_validation_error(
                "auth.apiKey",
                "auth.apiKey must be a string",
            ))
        }
    };
    match method.to_ascii_lowercase().as_str() {
        "apikey" | "api_key" => Ok(Some(ConnectAuth::ApiKey(api_key))),
        "oauth" => Ok(Some(ConnectAuth::OAuth)),
        "none" => Ok(Some(ConnectAuth::None)),
        _ => Err(field_validation_error(
            "auth.method",
            format!("unsupported auth method: {method}"),
        )),
    }
}

fn connect_model_to_create(input: &ConnectModelInput) -> ModelCreate {
    ModelCreate {
        model_id: input.model_id.clone().unwrap_or_default(),
        name: input.name.clone(),
        api: input.api.clone(),
        base_url: input.base_url.clone(),
        reasoning: input.reasoning,
        input: input.input.clone(),
        input_limits: input.input_limits.clone(),
        context_window: input.context_window,
        max_tokens: input.max_tokens,
        cost: input.cost.clone(),
        cost_tiers: input.cost_tiers.clone(),
        headers: input.headers.clone(),
        compat: input.compat.clone(),
        thinking_level_map: input.thinking_level_map.clone(),
        is_enabled: Some(true),
        sort_order: input.sort_order,
    }
}

fn validate_connect_models(models: Option<&Vec<ConnectModelInput>>) -> ApiResult<Vec<ModelCreate>> {
    let mut out = Vec::new();
    for (index, item) in models.into_iter().flatten().enumerate() {
        let create = connect_model_to_create(item);
        if let Err((_status, Json(body))) = model_insert_params(&create) {
            let detail = body
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or("invalid model entry");
            return Err(field_validation_error(
                "models",
                format!("models[{index}]: {detail}"),
            ));
        }
        out.push(create);
    }
    Ok(out)
}

fn catalog_model_to_create(
    model: &crate::model_catalog::CatalogModel,
    index: usize,
) -> ModelCreate {
    ModelCreate {
        model_id: model.model_id.clone(),
        name: Some(model.name.clone()),
        api: Some(model.api.clone()),
        base_url: Some(model.base_url.clone()),
        reasoning: Some(model.reasoning),
        input: Some(model.input.clone()),
        input_limits: None,
        context_window: model.context_window,
        max_tokens: model.max_tokens,
        cost: model.cost.as_ref().map(|cost| CostInput {
            input: Some(cost.input),
            output: Some(cost.output),
            cache_read: Some(cost.cache_read),
            cache_write: Some(cost.cache_write),
        }),
        cost_tiers: model.cost_tiers.clone(),
        headers: None,
        compat: model.compat.clone(),
        thinking_level_map: model.thinking_level_map.clone(),
        is_enabled: Some(true),
        sort_order: Some(index as i64),
    }
}

pub(crate) fn find_catalog_provider(
    provider_id: Option<&str>,
    provider_name: Option<&str>,
    name: Option<&str>,
    base_url: Option<&str>,
    api: Option<&str>,
) -> Option<&'static crate::model_catalog::CatalogProvider> {
    let providers = crate::model_catalog::providers();
    if let Some(id) = provider_id.map(str::trim).filter(|value| !value.is_empty()) {
        if let Some(provider) = providers.iter().find(|provider| provider.id.eq_ignore_ascii_case(id)) {
            return Some(provider);
        }
    }
    for needle in [provider_name, name].into_iter().flatten() {
        let needle = needle.trim();
        if needle.is_empty() {
            continue;
        }
        if let Some(provider) = providers.iter().find(|provider| {
            provider.id.eq_ignore_ascii_case(needle)
                || provider.name.eq_ignore_ascii_case(needle)
        }) {
            return Some(provider);
        }
    }
    if let Some(base_url) = base_url {
        let request_key = match api {
            Some(api) => normalize_provider_base_url(api, base_url).ok(),
            None => normalize_base_url_strict(base_url).ok(),
        };
        if let Some(request_key) = request_key {
            if let Some(provider) = providers.iter().find(|provider| {
                normalize_provider_base_url(&provider.api, &provider.base_url)
                    .ok()
                    .as_deref()
                    == Some(request_key.as_str())
            }) {
                return Some(provider);
            }
        }
    }
    None
}

fn is_loopback_base_url(base_url: &str) -> bool {
    url_host(base_url)
        .map(|host| matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1"))
        .unwrap_or(false)
}

fn auth_method_label(auth_type: &str) -> &'static str {
    match auth_type {
        AUTH_TYPE_API_KEY => "apiKey",
        AUTH_TYPE_OAUTH => "oauth",
        _ => "none",
    }
}

fn build_request_headers(
    token: Option<&str>,
    headers_json: &str,
    include_anthropic_version: bool,
) -> reqwest::header::HeaderMap {
    use reqwest::header::{HeaderMap as ReqHeaderMap, HeaderName, HeaderValue};
    let mut headers = ReqHeaderMap::new();
    if let Some(token) = token.map(str::trim).filter(|value| !value.is_empty()) {
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
        if let Ok(value) = HeaderValue::from_str(token) {
            headers.insert(HeaderName::from_static("x-api-key"), value);
        }
    }
    for (name, value) in headers_from_json(&parse_json_object(headers_json)) {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            headers.insert(name, value);
        }
    }
    if include_anthropic_version {
        headers.insert(
            HeaderName::from_static("anthropic-version"),
            HeaderValue::from_static("2023-06-01"),
        );
    }
    headers
}

fn http_client_with_timeout(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn reqwest_error_text(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "upstream request timed out".to_string()
    } else if error.is_connect() {
        "upstream connection failed".to_string()
    } else {
        "upstream request failed".to_string()
    }
}

async fn fetch_models_raw(
    api: &str,
    base_url: &str,
    headers: &reqwest::header::HeaderMap,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(reqwest::StatusCode, String), String> {
    let url = models_endpoint(api, base_url);
    let response = http_client_with_timeout(timeout)
        .get(&url)
        .headers(headers.clone())
        .send()
        .await
        .map_err(|error| reqwest_error_text(&error))?;
    let status = response.status();
    if let Some(length) = response.content_length() {
        if length > max_bytes as u64 {
            return Err("model listing is too large".to_string());
        }
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| reqwest_error_text(&error))?;
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err("model listing is too large".to_string());
        }
        body.extend_from_slice(&chunk);
    }
    let text = String::from_utf8_lossy(&body).to_string();
    Ok((status, text))
}

pub(crate) fn parse_model_list_or_error(body: &str) -> Result<Vec<DiscoveredModel>, String> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Err("upstream returned invalid JSON".to_string());
    };
    if !value.is_array() && !value.is_object() {
        return Err("upstream returned an invalid model list".to_string());
    }
    Ok(parse_discovered_models(body))
}

pub(crate) async fn resolve_provider_discovery_auth(
    pool: &DbPool,
    provider: &LlmProviderRow,
) -> Result<(Option<String>, Vec<String>), (String, bool)> {
    let resolution = crate::llm_oauth::resolve_provider_auth_for_row(pool, provider, None).await?;
    Ok((
        resolution
            .access_token
            .clone()
            .or_else(|| resolution.api_key.clone()),
        resolution.secrets(),
    ))
}

fn build_request_headers_for_resolution(
    api: &str,
    headers_json: &str,
    resolution: &AuthResolution,
) -> reqwest::header::HeaderMap {
    use reqwest::header::{HeaderMap as ReqHeaderMap, HeaderName, HeaderValue};
    if !resolution.oauth {
        return build_request_headers(
            resolution.api_key.as_deref(),
            headers_json,
            api == "anthropic-messages",
        );
    }
    let mut headers = ReqHeaderMap::new();
    for (name, value) in headers_from_json(&parse_json_object(headers_json)) {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            headers.insert(name, value);
        }
    }
    for (name, value) in &resolution.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            headers.insert(name, value);
        }
    }
    if api == "anthropic-messages" {
        headers.entry(HeaderName::from_static("anthropic-version"))
            .or_insert_with(|| HeaderValue::from_static("2023-06-01"));
    }
    headers
}

pub(crate) async fn fetch_provider_models_with_timeout(
    pool: &DbPool,
    provider: &LlmProviderRow,
    timeout: Duration,
) -> Result<(reqwest::StatusCode, String), (String, bool)> {
    fetch_provider_models_with_timeout_oauth(pool, provider, None, timeout).await
}

pub(crate) async fn fetch_provider_models_with_timeout_oauth(
    pool: &DbPool,
    provider: &LlmProviderRow,
    oauth: Option<&Arc<OAuthFlowState>>,
    timeout: Duration,
) -> Result<(reqwest::StatusCode, String), (String, bool)> {
    let resolution = crate::llm_oauth::resolve_provider_auth_for_row(pool, provider, oauth).await?;
    let secrets = resolution.secrets();
    let effective_base_url = resolution.effective_base_url(&provider.base_url).to_string();
    let headers = build_request_headers_for_resolution(
        &provider.api,
        &provider.headers_json,
        &resolution,
    );
    fetch_models_raw(
        &provider.api,
        &effective_base_url,
        &headers,
        timeout,
        MAX_DISCOVERY_BODY_BYTES,
    )
    .await
    .map_err(|error| (sanitize_error_message(&error, &secrets), false))
}

async fn discover_provider_models_with_timeout_oauth(
    pool: &DbPool,
    input: DiscoverProviderRequest,
    oauth: Option<&Arc<OAuthFlowState>>,
    timeout: Duration,
) -> ApiResult<Value> {
    let api = validate_api_value(input.api.as_deref().unwrap_or(""))
        .map_err(|message| field_validation_error("api", message))?;
    let raw_base_url = input
        .base_url
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| field_validation_error("baseUrl", "baseUrl is required"))?;
    let mut base_url = normalize_provider_base_url(&api, raw_base_url)
        .map_err(|message| invalid_url_error(&message))?;
    let headers_value = validate_headers_value(input.headers.as_ref(), "headers")?;

    let mut secrets = Vec::new();
    let mut resolution: Option<AuthResolution> = None;
    let explicit_key = input
        .api_key
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string);
    let mut headers_json = headers_value
        .as_ref()
        .map(|value| value.to_string());
    let token = if let Some(key) = explicit_key {
        secrets.push(key.clone());
        Some(key)
    } else if let Some(provider_id) = input
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let provider = get_provider_row(pool, provider_id)
            .await
            .map_err(internal_error)?
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({
                        "error": "provider_not_found",
                        "detail": PROVIDER_NOT_FOUND,
                    })),
                )
            })?;
        if headers_json.is_none() {
            headers_json = Some(provider.headers_json.clone());
        }
        match crate::llm_oauth::resolve_provider_auth_for_row(pool, &provider, oauth).await {
            Ok(provider_resolution) => {
                secrets.extend(provider_resolution.secrets());
                if let Some(override_url) = provider_resolution.base_url.as_deref() {
                    base_url = normalize_provider_base_url(&api, override_url)
                        .unwrap_or_else(|_| override_url.trim_end_matches('/').to_string());
                }
                let token = provider_resolution
                    .access_token
                    .clone()
                    .or_else(|| provider_resolution.api_key.clone());
                resolution = Some(provider_resolution);
                token
            }
            Err((message, _reauth)) => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": "auth_unavailable",
                        "detail": sanitize_error_message(&message, &secrets),
                    })),
                ))
            }
        }
    } else {
        None
    };

    let headers_json = headers_json.unwrap_or_else(|| "{}".to_string());
    let headers = if let Some(resolution) = resolution.as_ref() {
        build_request_headers_for_resolution(&api, &headers_json, resolution)
    } else {
        build_request_headers(
            token.as_deref(),
            &headers_json,
            api == "anthropic-messages",
        )
    };
    let (status, body) = fetch_models_raw(
        &api,
        &base_url,
        &headers,
        timeout,
        MAX_DISCOVERY_BODY_BYTES,
    )
    .await
    .map_err(|error| upstream_error(sanitize_error_message(&error, &secrets)))?;
    if !status.is_success() {
        return Err(upstream_error(format!(
            "upstream returned HTTP {}",
            status.as_u16()
        )));
    }
    let models = parse_model_list_or_error(&body)
        .map_err(|error| upstream_error(sanitize_error_message(&error, &secrets)))?;
    let models = serde_json::to_value(&models)
        .map_err(|error| internal_error(error))?;
    Ok(json!({
        "endpoint": models_endpoint(&api, &base_url),
        "models": models,
    }))
}

pub(crate) async fn discover_provider_models_with_timeout(
    pool: &DbPool,
    input: DiscoverProviderRequest,
    timeout: Duration,
) -> ApiResult<Value> {
    discover_provider_models_with_timeout_oauth(pool, input, None, timeout).await
}

pub async fn discover_provider_models(
    pool: &DbPool,
    input: DiscoverProviderRequest,
) -> ApiResult<Value> {
    discover_provider_models_with_timeout(pool, input, DEFAULT_DISCOVERY_TIMEOUT).await
}

async fn insert_model_create_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    provider_id: &str,
    create: &ModelCreate,
    user_id: &str,
) -> ApiResult<bool> {
    let params = model_insert_params(create)?;
    let id = gen_prefix_random_id("lm", 16);
    let result = sqlx::query(
        "INSERT INTO llm_models \
         (id, provider_id, model_id, name, api, base_url, reasoning, input_json, input_limits_json, \
          context_window, max_tokens, cost_input, cost_output, cost_cache_read, cost_cache_write, \
          cost_tiers_json, headers_json, compat_json, thinking_level_map_json, is_enabled, sort_order, \
          created_by, updated_by) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(provider_id, model_id) DO NOTHING",
    )
    .bind(&id)
    .bind(provider_id)
    .bind(&params.0)
    .bind(&params.1)
    .bind(&params.2)
    .bind(&params.3)
    .bind(params.4)
    .bind(&params.5)
    .bind(&params.6)
    .bind(params.7)
    .bind(params.8)
    .bind(params.9)
    .bind(params.10)
    .bind(params.11)
    .bind(params.12)
    .bind(&params.13)
    .bind(&params.14)
    .bind(&params.15)
    .bind(&params.16)
    .bind(params.17)
    .bind(params.18)
    .bind(user_id)
    .bind(user_id)
    .execute(&mut **tx)
    .await
    .map_err(internal_error)?;
    Ok(result.rows_affected() > 0)
}

fn choose_catalog_model_row(
    catalog: Option<&crate::model_catalog::CatalogProvider>,
    rows: &[(String, String, bool, i64)],
    enabled_only: bool,
) -> Option<(String, String)> {
    if let Some(catalog) = catalog {
        for catalog_model in &catalog.models {
            if let Some((row_id, model_id, _, _)) = rows.iter().find(|(_, model_id, enabled, _)| {
                model_id == &catalog_model.model_id && (!enabled_only || *enabled)
            }) {
                return Some((row_id.clone(), model_id.clone()));
            }
        }
    }
    rows.iter()
        .find(|(_, _, enabled, _)| !enabled_only || *enabled)
        .map(|(row_id, model_id, _, _)| (row_id.clone(), model_id.clone()))
}

pub(crate) async fn connect_provider_with_timeout(
    pool: &DbPool,
    input: ConnectRequest,
    user_id: &str,
    discovery_timeout: Duration,
) -> ApiResult<Value> {
    connect_provider_with_timeout_oauth(pool, input, user_id, None, discovery_timeout).await
}

async fn connect_provider_with_timeout_oauth(
    pool: &DbPool,
    input: ConnectRequest,
    user_id: &str,
    oauth: Option<&Arc<OAuthFlowState>>,
    discovery_timeout: Duration,
) -> ApiResult<Value> {
    let intent = input
        .intent
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("custom")
        .to_string();
    if !matches!(intent.as_str(), "recommended" | "local" | "custom") {
        return Err(field_validation_error(
            "intent",
            "intent must be recommended, local, or custom",
        ));
    }
    let api = validate_api_value(input.api.as_deref().unwrap_or(""))
        .map_err(|message| field_validation_error("api", message))?;
    let raw_base_url = input
        .base_url
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| field_validation_error("baseUrl", "baseUrl is required"))?;
    let normalized_base_url = normalize_provider_base_url(&api, raw_base_url)
        .map_err(|message| invalid_url_error(&message))?;
    let headers_value = validate_headers_value(input.headers.as_ref(), "headers")?;
    let compat_value = validate_compat_value(input.compat.as_ref())?;
    let auth = parse_connect_auth(input.auth.as_ref())?;
    let explicit_baseline = match input.baseline.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        None => None,
        Some("catalog") => Some("catalog"),
        Some("manual") => Some("manual"),
        Some("none") => Some("none"),
        Some(other) => {
            return Err(field_validation_error(
                "baseline",
                format!("unsupported baseline: {other}"),
            ))
        }
    };
    let request_models = validate_connect_models(input.models.as_ref())?;
    let provider_id_input = input
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let provider_name_input = input
        .provider_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let request_catalog = find_catalog_provider(
        provider_id_input.as_deref(),
        provider_name_input.as_deref(),
        input.name.as_deref(),
        Some(&normalized_base_url),
        Some(&api),
    );

    let requested_name = match input.name.as_deref() {
        Some(value) => {
            let value = value.trim();
            if value.is_empty() {
                return Err(field_validation_error("name", "name is required"));
            }
            value.to_string()
        }
        None => provider_name_input
            .clone()
            .or_else(|| request_catalog.map(|provider| provider.name.clone()))
            .or_else(|| url_host(&normalized_base_url))
            .or_else(|| provider_id_input.clone())
            .unwrap_or_else(|| "Provider".to_string()),
    };

    let mut tx = pool.begin().await.map_err(internal_error)?;
    let existing_providers: Vec<LlmProviderRow> = sqlx::query_as(
        "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
         auth_type, auth_version FROM llm_providers",
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(internal_error)?;

    let existing_by_url = existing_providers.iter().find(|provider| {
        provider.api == api
            && normalize_provider_base_url(&provider.api, &provider.base_url)
                .map(|value| value == normalized_base_url)
                .unwrap_or_else(|_| {
                    provider.base_url.trim().trim_end_matches('/') == normalized_base_url
                })
    });
    let existing_by_id = provider_id_input
        .as_deref()
        .and_then(|id| existing_providers.iter().find(|provider| provider.id == id));
    let existing = existing_by_url.or(existing_by_id);
    let provider_id = existing
        .map(|provider| provider.id.clone())
        .unwrap_or_else(|| gen_prefix_random_id("lp", 16));
    let created = existing.is_none();

    let resolved_catalog = request_catalog.or_else(|| {
        existing.and_then(|provider| {
            find_catalog_provider(
                None,
                None,
                Some(&provider.name),
                Some(&provider.base_url),
                Some(&provider.api),
            )
        })
    });

    let baseline_mode = match explicit_baseline {
        Some(value) => value,
        None => {
            if !request_models.is_empty() {
                "manual"
            } else if intent == "recommended" || resolved_catalog.is_some() {
                "catalog"
            } else {
                "none"
            }
        }
    };
    let mut catalog_models = Vec::new();
    if baseline_mode == "catalog" {
        if let Some(catalog) = resolved_catalog {
            catalog_models = catalog
                .models
                .iter()
                .enumerate()
                .map(|(index, model)| catalog_model_to_create(model, index))
                .collect();
        } else if request_models.is_empty() {
            return Err(field_validation_error(
                "baseline",
                "catalog provider not found for baseline import",
            ));
        }
    }
    let models_to_import: Vec<ModelCreate> = catalog_models
        .into_iter()
        .chain(request_models.into_iter())
        .collect();
    for create in &models_to_import {
        if let Err((_status, Json(body))) = model_insert_params(create) {
            let detail = body
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or("invalid model entry");
            return Err(field_validation_error(
                "models",
                format!("invalid model entry: {detail}"),
            ));
        }
    }

    let oauth_existed = if let Some(existing) = existing {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM llm_provider_oauth WHERE provider_id = ?)",
        )
        .bind(&existing.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal_error)?
    } else {
        false
    };

    let final_name = existing
        .map(|provider| provider.name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| requested_name.clone());
    let conflict: Option<(String,)> = sqlx::query_as(
        "SELECT id FROM llm_providers WHERE name = ? COLLATE NOCASE AND id <> ? LIMIT 1",
    )
    .bind(&final_name)
    .bind(existing.map(|provider| provider.id.as_str()).unwrap_or(""))
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal_error)?;
    if conflict.is_some() {
        return Err(name_conflict_error());
    }

    let provider_was_disabled = existing.map(|provider| !provider.is_enabled).unwrap_or(false);
    let mut headers_json = existing
        .map(|provider| provider.headers_json.clone())
        .filter(|raw| !parse_json_object(raw).as_object().map_or(true, |object| object.is_empty()))
        .or_else(|| headers_value.as_ref().map(|value| value.to_string()))
        .unwrap_or_else(|| "{}".to_string());
    if headers_json.trim().is_empty() {
        headers_json = "{}".to_string();
    }
    let mut compat_json = existing
        .map(|provider| provider.compat_json.clone())
        .filter(|raw| !parse_json_object(raw).as_object().map_or(true, |object| object.is_empty()))
        .or_else(|| compat_value.as_ref().map(|value| value.to_string()))
        .unwrap_or_else(|| "{}".to_string());
    if compat_json.trim().is_empty() {
        compat_json = "{}".to_string();
    }
    let final_api = existing
        .map(|provider| provider.api.clone())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(api.clone());
    let final_base_url = existing
        .map(|provider| provider.base_url.clone())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| normalized_base_url.clone());
    let sort_order = existing.map(|provider| provider.sort_order).unwrap_or(0);

    let mut new_api_key = existing
        .and_then(|provider| provider.api_key.clone())
        .filter(|value| !value.trim().is_empty());
    let mut new_auth_type = existing
        .map(|provider| provider.auth_type.clone())
        .unwrap_or_else(|| AUTH_TYPE_NONE.to_string());
    let mut auth_version = existing.map(|provider| provider.auth_version).unwrap_or(0);
    let mut delete_oauth = false;
    match auth {
        None => {}
        Some(ConnectAuth::ApiKey(Some(key))) if !key.trim().is_empty() => {
            let material = new_auth_type != AUTH_TYPE_API_KEY
                || new_api_key.as_deref() != Some(key.as_str())
                || oauth_existed;
            new_api_key = Some(key);
            new_auth_type = AUTH_TYPE_API_KEY.to_string();
            if material {
                auth_version += 1;
            }
            if oauth_existed {
                delete_oauth = true;
            }
        }
        Some(ConnectAuth::ApiKey(_)) => {}
        Some(ConnectAuth::OAuth) => {
            let existing_oauth = existing
                .map(|provider| provider.auth_type == AUTH_TYPE_OAUTH)
                .unwrap_or(false);
            if existing.is_none() || (!oauth_existed && !existing_oauth) {
                return Err(auth_required_error(
                    "OAuth login is required before connecting this provider",
                ));
            }
            let material = new_auth_type != AUTH_TYPE_OAUTH || new_api_key.is_some();
            if material {
                new_auth_type = AUTH_TYPE_OAUTH.to_string();
                new_api_key = None;
                auth_version += 1;
            }
        }
        Some(ConnectAuth::None) => {
            if existing.is_none() {
                new_api_key = None;
                new_auth_type = AUTH_TYPE_NONE.to_string();
            } else {
                let has_auth_material = new_auth_type == AUTH_TYPE_API_KEY
                    && new_api_key.is_some()
                    || new_auth_type == AUTH_TYPE_OAUTH
                    || oauth_existed
                    || new_api_key.is_some();
                if !has_auth_material && new_auth_type != AUTH_TYPE_NONE {
                    new_auth_type = AUTH_TYPE_NONE.to_string();
                    auth_version += 1;
                }
            }
        }
    }

    if created {
        let result = sqlx::query(
            "INSERT INTO llm_providers \
             (id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
              auth_type, auth_version, created_by, updated_by) \
             VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?, ?, ?)",
        )
        .bind(&provider_id)
        .bind(&final_name)
        .bind(&final_api)
        .bind(&final_base_url)
        .bind(&new_api_key)
        .bind(&headers_json)
        .bind(&compat_json)
        .bind(sort_order)
        .bind(&new_auth_type)
        .bind(auth_version)
        .bind(user_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await;
        if let Err(error) = result {
            return Err(if is_unique_violation(&error) {
                name_conflict_error()
            } else {
                internal_error(error)
            });
        }
    } else {
        let result = sqlx::query(
            "UPDATE llm_providers SET name = ?, api = ?, base_url = ?, api_key = ?, \
             headers_json = ?, compat_json = ?, is_enabled = 1, sort_order = ?, auth_type = ?, \
             auth_version = ?, updated_by = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
        )
        .bind(&final_name)
        .bind(&final_api)
        .bind(&final_base_url)
        .bind(&new_api_key)
        .bind(&headers_json)
        .bind(&compat_json)
        .bind(sort_order)
        .bind(&new_auth_type)
        .bind(auth_version)
        .bind(user_id)
        .bind(&provider_id)
        .execute(&mut *tx)
        .await;
        if let Err(error) = result {
            return Err(if is_unique_violation(&error) {
                name_conflict_error()
            } else {
                internal_error(error)
            });
        }
    }
    if delete_oauth {
        sqlx::query("DELETE FROM llm_provider_oauth WHERE provider_id = ?")
            .bind(&provider_id)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
    }
    sqlx::query("DELETE FROM llm_provider_refresh WHERE provider_id = ?")
        .bind(&provider_id)
        .execute(&mut *tx)
        .await
        .map_err(internal_error)?;

    let mut baseline_imported = 0usize;
    for create in &models_to_import {
        if insert_model_create_tx(&mut tx, &provider_id, create, user_id).await? {
            baseline_imported += 1;
        }
    }

    let mut model_rows: Vec<(String, String, bool, i64)> = sqlx::query_as(
        "SELECT id, model_id, is_enabled, sort_order FROM llm_models \
         WHERE provider_id = ? ORDER BY sort_order, model_id",
    )
    .bind(&provider_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(internal_error)?;
    if model_rows.is_empty() {
        return Err(field_validation_error(
            "models",
            "at least one model is required to connect a provider",
        ));
    }
    let mut enabled_scope_adjusted = provider_was_disabled;
    if !model_rows.iter().any(|(_, _, enabled, _)| *enabled) {
        let Some((row_id, _)) = choose_catalog_model_row(resolved_catalog, &model_rows, false) else {
            return Err(field_validation_error(
                "models",
                "at least one enabled model is required",
            ));
        };
        sqlx::query("UPDATE llm_models SET is_enabled = 1, updated_at = CURRENT_TIMESTAMP WHERE id = ?")
            .bind(&row_id)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
        for row in &mut model_rows {
            if row.0 == row_id {
                row.2 = true;
            }
        }
        enabled_scope_adjusted = true;
    }

    let global_default: Option<(String, String, String)> = sqlx::query_as(
        "SELECT id, provider_id, model_id FROM llm_models WHERE is_default = 1 LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal_error)?;
    let mut default_auto_set = false;
    if global_default.is_none() {
        let Some((row_id, _)) = choose_catalog_model_row(resolved_catalog, &model_rows, true) else {
            return Err(field_validation_error(
                "models",
                "at least one enabled model is required",
            ));
        };
        sqlx::query("UPDATE llm_models SET is_default = 1, updated_at = CURRENT_TIMESTAMP WHERE id = ?")
            .bind(&row_id)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
        default_auto_set = true;
    }

    tx.commit().await.map_err(internal_error)?;
    let _ = invalidate_provider_refresh(pool, &provider_id).await;
    invalidate_llm_cache_for_pool(pool);

    let discover_enabled = input.discover.unwrap_or(true);
    let mut discovered_count = 0usize;
    let mut appended_from_discovery = 0usize;
    let mut discovery_warning: Option<String> = None;
    let mut reauth_required = false;
    if discover_enabled {
        let provider_row = get_provider_row(pool, &provider_id)
            .await
            .map_err(internal_error)?
            .ok_or_else(|| api_error(StatusCode::INTERNAL_SERVER_ERROR, PROVIDER_NOT_FOUND))?;
        let none_allowed = provider_row.auth_type == AUTH_TYPE_NONE
            && (intent != "recommended" || is_loopback_base_url(&provider_row.base_url));
        let auth_configured = match provider_row.auth_type.as_str() {
            AUTH_TYPE_API_KEY => provider_row
                .api_key
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty()),
            AUTH_TYPE_OAUTH => true,
            _ => none_allowed,
        };
        if !auth_configured {
            discovery_warning = Some(
                "authentication is required for upstream model discovery".to_string(),
            );
        } else {
            match fetch_provider_models_with_timeout_oauth(pool, &provider_row, oauth, discovery_timeout).await {
                Ok((status, body)) if !status.is_success() => {
                    discovery_warning = Some(format!(
                        "upstream returned HTTP {}",
                        status.as_u16()
                    ));
                }
                Ok((_status, body)) => match parse_model_list_or_error(&body) {
                    Err(error) => {
                        discovery_warning = Some(sanitize_error_message(&error, &[]));
                    }
                    Ok(models) => {
                        discovered_count = models.len();
                        if !models.is_empty() {
                            let mut tx2 = pool.begin().await.map_err(internal_error)?;
                            let mut tx_appended = 0usize;
                            let mut tx_error = None;
                            for model in models {
                                let create = ModelCreate {
                                    model_id: model.model_id,
                                    name: model.name,
                                    api: None,
                                    base_url: None,
                                    reasoning: model.reasoning,
                                    input: model.input,
                                    input_limits: None,
                                    context_window: model.context_window,
                                    max_tokens: model.max_tokens,
                                    cost: None,
                                    cost_tiers: None,
                                    headers: None,
                                    compat: None,
                                    thinking_level_map: model.thinking_level_map,
                                    is_enabled: Some(true),
                                    sort_order: None,
                                };
                                match insert_model_create_tx(&mut tx2, &provider_id, &create, user_id).await {
                                    Ok(inserted) => {
                                        if inserted {
                                            tx_appended += 1;
                                        }
                                    }
                                    Err(_) => {
                                        tx_error = Some(
                                            "failed to append discovered models".to_string(),
                                        );
                                        break;
                                    }
                                }
                            }
                            if tx_error.is_some() {
                                drop(tx2);
                                appended_from_discovery = 0;
                                discovery_warning = tx_error;
                            } else {
                                tx2.commit().await.map_err(internal_error)?;
                                appended_from_discovery = tx_appended;
                                if appended_from_discovery > 0 {
                                    invalidate_llm_cache_for_pool(pool);
                                }
                            }
                        }
                    }
                },
                Err((message, reauth)) => {
                    reauth_required = reauth;
                    let provider = get_provider_row(pool, &provider_id).await.ok().flatten();
                    let mut secrets = Vec::new();
                    if let Some(provider) = provider.as_ref() {
                        if let Ok((_token, provider_secrets)) =
                            resolve_provider_discovery_auth(pool, provider).await
                        {
                            secrets.extend(provider_secrets);
                        }
                        if let Some(key) = provider.api_key.as_ref() {
                            secrets.push(key.clone());
                        }
                    }
                    discovery_warning = Some(sanitize_error_message(&message, &secrets));
                }
            }
        }
    }

    let provider_view = load_provider_view(pool, &provider_id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::INTERNAL_SERVER_ERROR, PROVIDER_NOT_FOUND))?;
    let (enabled_count, total_count): (i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(CASE WHEN is_enabled = 1 THEN 1 ELSE 0 END), 0), COUNT(*) \
         FROM llm_models WHERE provider_id = ?",
    )
    .bind(&provider_id)
    .fetch_one(pool)
    .await
    .map_err(internal_error)?;
    let default_row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT m.provider_id, m.model_id, p.name FROM llm_models m \
         JOIN llm_providers p ON p.id = m.provider_id WHERE m.is_default = 1 LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .map_err(internal_error)?;
    let default_model = default_row.map(|(provider, model_id, _provider_name)| {
        let auto_set = default_auto_set && provider == provider_id;
        json!({
            "provider": provider,
            "modelId": model_id,
            "autoSet": auto_set,
        })
    });
    let summary = json!({
        "providerId": provider_id,
        "providerName": provider_view.name,
        "authMethod": auth_method_label(&provider_view.auth_type),
        "baselineImported": baseline_imported,
        "discoveredCount": discovered_count,
        "appendedFromDiscovery": appended_from_discovery,
        "enabledCount": enabled_count.max(0) as usize,
        "totalCount": total_count.max(0) as usize,
        "defaultModel": default_model,
        "enabledScopeAdjusted": enabled_scope_adjusted,
        "discoveryWarning": discovery_warning,
        "reauthRequired": if reauth_required { Some(true) } else { None },
    });
    let mut summary = summary;
    if !reauth_required {
        if let Some(object) = summary.as_object_mut() {
            object.remove("reauthRequired");
        }
    }
    Ok(json!({
        "providerId": provider_id,
        "status": if created { "created" } else { "merged" },
        "provider": provider_view,
        "summary": summary,
    }))
}

pub async fn connect_provider(
    pool: &DbPool,
    input: ConnectRequest,
    user_id: &str,
) -> ApiResult<Value> {
    connect_provider_with_timeout(pool, input, user_id, DEFAULT_DISCOVERY_TIMEOUT).await
}

async fn discover_providers_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Json(input): Json<DiscoverProviderRequest>,
) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    let response = discover_provider_models_with_timeout_oauth(
        &state.db_pool,
        input,
        Some(&state.oauth),
        DEFAULT_DISCOVERY_TIMEOUT,
    )
    .await?;
    Ok(Json(response))
}

async fn connect_provider_handler(
    State(state): State<LlmState>,
    headers: HeaderMap,
    Json(input): Json<ConnectRequest>,
) -> ApiResult<Json<Value>> {
    let claims = require_admin(&headers)?;
    let response = connect_provider_with_timeout_oauth(
        &state.db_pool,
        input,
        &claims.sub,
        Some(&state.oauth),
        DEFAULT_DISCOVERY_TIMEOUT,
    )
    .await?;
    Ok(Json(response))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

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
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("migrations run");
        pool
    }

    fn provider_input(name: &str, key: Option<&str>) -> ProviderCreate {
        ProviderCreate {
            name: name.to_string(),
            api: Some("openai-completions".to_string()),
            base_url: "https://example.test/v1".to_string(),
            api_key: key.map(|value| value.to_string()),
            headers: Some(json!({ "X-Test": "1" })),
            compat: Some(json!({})),
            is_enabled: Some(true),
            sort_order: None,
        }
    }

    fn model_input(id: &str, default: bool) -> ModelCreate {
        ModelCreate {
            model_id: id.to_string(),
            name: Some(format!("Model {id}")),
            api: None,
            base_url: None,
            reasoning: Some(true),
            input: Some(vec!["text".to_string(), "image".to_string()]),
            input_limits: None,
            context_window: Some(128_000),
            max_tokens: Some(8192),
            cost: Some(CostInput {
                input: Some(1.0),
                output: Some(2.0),
                cache_read: Some(0.5),
                cache_write: Some(0.5),
            }),
            cost_tiers: None,
            headers: None,
            compat: None,
            thinking_level_map: None,
            is_enabled: Some(true),
            sort_order: None,
        }
    }

    #[test]
    fn discovered_models_capture_capabilities() {
        let body = r#"{
            "data": [
                {
                    "id": "models/gpt-x",
                    "display_name": "GPT X",
                    "context_length": "128000",
                    "max_output_tokens": 8192,
                    "reasoning": true,
                    "supported_efforts": ["low", "high", "max"],
                    "architecture": { "input_modalities": ["text", "image", "audio"] }
                },
                { "id": "models/gpt-x", "name": "Duplicate" },
                { "id": "plain" }
            ]
        }"#;
        let models = parse_discovered_models(body);
        assert_eq!(models.len(), 2);
        let gpt = models.iter().find(|model| model.model_id == "gpt-x").unwrap();
        assert_eq!(gpt.name.as_deref(), Some("GPT X"));
        assert_eq!(gpt.context_window, Some(128_000));
        assert_eq!(gpt.max_tokens, Some(8192));
        assert_eq!(gpt.reasoning, Some(true));
        assert_eq!(gpt.input.as_deref(), Some(&["text".to_string(), "image".to_string()][..]));
        let map = gpt.thinking_level_map.as_ref().and_then(Value::as_object).unwrap();
        assert_eq!(map.get("minimal"), Some(&Value::Null));
        assert_eq!(map.get("high"), None);
        assert_eq!(map.get("xhigh"), Some(&Value::Null));
        assert_eq!(map.get("max"), Some(&Value::String("max".to_string())));
    }

    #[test]
    fn discovered_models_preserve_rich_live_metadata_and_filter_non_chat() {
        let body = r#"[
            {
                "id": "chat-rich",
                "display_name": "Chat Rich",
                "limit": { "context": 131072, "output": 16384 },
                "capabilities": {
                    "reasoning": { "supported": true, "effort": ["low", "high", "xhigh", "max"] }
                },
                "modalities": { "input": ["text", "image/jpeg", "audio"] },
                "cost": {
                    "text": {
                        "input": { "price": 0.15, "cache": { "read": 0.003 } },
                        "output": { "price": 0.6 },
                        "cache": { "write": 0.01 }
                    }
                },
                "cost_tiers": [
                    { "inputTokensAbove": 100000, "input": 0.3, "output": 1.2 }
                ]
            },
            { "id": "embed-1", "type": "embedding" },
            { "id": "image-model", "model_type": "image" },
            { "id": "audio-model", "task": "audio" },
            { "id": "video-model", "kind": "video" },
            { "id": "tts-model", "category": "tts" },
            { "id": "rerank-model", "type": "rerank" },
            { "id": "moderation-model", "type": "moderation" },
            { "id": "decision-model", "type": "decision" },
            { "id": "text-embedding-3-small" }
        ]"#;
        let models = parse_discovered_models(body);
        assert_eq!(models.len(), 1);
        let model = &models[0];
        assert_eq!(model.model_id, "chat-rich");
        assert_eq!(model.name.as_deref(), Some("Chat Rich"));
        assert_eq!(model.context_window, Some(131072));
        assert_eq!(model.max_tokens, Some(16384));
        assert_eq!(model.reasoning, Some(true));
        assert_eq!(
            model.input.as_deref(),
            Some(&["text".to_string(), "image".to_string()][..])
        );
        let map = model.thinking_level_map.as_ref().and_then(Value::as_object).unwrap();
        assert_eq!(map.get("minimal"), Some(&Value::Null));
        assert_eq!(map.get("high"), None);
        assert_eq!(map.get("xhigh"), Some(&Value::String("xhigh".to_string())));
        assert_eq!(map.get("max"), Some(&Value::String("max".to_string())));
        let cost = model.cost.as_ref().unwrap();
        assert_eq!(cost.input, Some(0.15));
        assert_eq!(cost.output, Some(0.6));
        assert_eq!(cost.cache_read, Some(0.003));
        assert_eq!(cost.cache_write, Some(0.01));
        assert!(model.cost_tiers.as_ref().unwrap().is_array());
    }

    #[test]
    fn discovered_models_accept_wrappers_and_top_level_cost_fields() {
        for wrapper in ["data", "models", "results", "items"] {
            let body = json!({
                wrapper: [{
                    "id": "flat-cost",
                    "input_cost": 0.25,
                    "output_cost": "0.75",
                    "cache_read_cost": 0.01,
                    "cache_write_cost": 0.02,
                    "cost_tiers": {"above": 200000}
                }]
            })
            .to_string();
            let models = parse_discovered_models(&body);
            assert_eq!(models.len(), 1, "wrapper {wrapper}");
            let cost = models[0].cost.as_ref().unwrap();
            assert_eq!(cost.input, Some(0.25));
            assert_eq!(cost.output, Some(0.75));
            assert_eq!(cost.cache_read, Some(0.01));
            assert_eq!(cost.cache_write, Some(0.02));
            assert!(models[0].cost_tiers.is_some());
        }
        let body = json!([
            { "id": "models/nested", "limit": { "context": "64000", "output": 4096 } }
        ])
        .to_string();
        let models = parse_discovered_models(&body);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].model_id, "nested");
        assert_eq!(models[0].context_window, Some(64000));
        assert_eq!(models[0].max_tokens, Some(4096));
    }

    #[test]
    fn discovered_models_cap_count() {
        let items: Vec<Value> = (0..1005)
            .map(|index| json!({ "id": format!("model-{index:04}") }))
            .collect();
        let body = serde_json::to_string(&json!({ "data": items })).unwrap();
        assert_eq!(parse_discovered_models(&body).len(), 1000);
    }

    #[tokio::test]
    async fn bundled_catalog_imports_without_validation_errors() {
        let pool = test_pool().await;
        let mut total = 0usize;
        for preset in provider_presets() {
            let provider = create_provider(
                &pool,
                ProviderCreate {
                    name: preset.name.clone(),
                    api: Some(preset.api.clone()),
                    base_url: preset.base_url.clone(),
                    api_key: None,
                    headers: None,
                    compat: None,
                    is_enabled: Some(true),
                    sort_order: None,
                },
                "admin",
            )
            .await
            .unwrap_or_else(|error| panic!("provider {} failed: {error:?}", preset.name));
            for model in preset.models {
                let input = ModelCreate {
                    model_id: model.model_id.clone(),
                    name: Some(model.name.clone()),
                    api: Some(model.api.clone()),
                    base_url: Some(model.base_url.clone()),
                    reasoning: Some(model.reasoning),
                    input: Some(model.input.clone()),
                    input_limits: None,
                    context_window: model.context_window,
                    max_tokens: model.max_tokens,
                    cost: model.cost.map(|cost| CostInput {
                        input: Some(cost.input),
                        output: Some(cost.output),
                        cache_read: Some(cost.cache_read),
                        cache_write: Some(cost.cache_write),
                    }),
                    cost_tiers: model.cost_tiers,
                    headers: None,
                    compat: model.compat,
                    thinking_level_map: model.thinking_level_map,
                    is_enabled: Some(true),
                    sort_order: None,
                };
                create_model(&pool, &provider.id, input, "admin")
                    .await
                    .unwrap_or_else(|error| panic!("model {}/{} failed: {error:?}", preset.id, model.model_id));
                total += 1;
            }
        }
        assert!(total >= 1000, "imported {total} models");
    }

    #[tokio::test]
    async fn provider_view_masks_the_api_key() {
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("OpenAI", Some("sk-secret-1234")), "admin")
            .await
            .unwrap();
        assert!(provider.api_key_set);
        assert_eq!(provider.api_key_hint.as_deref(), Some("••••1234"));
        let body = serde_json::to_string(&provider).unwrap();
        assert!(!body.contains("sk-secret-1234"));
    }

    #[test]
    fn provider_presets_are_offline_and_use_supported_apis() {
        let presets = provider_presets();
        assert!(presets.len() >= 10);
        let mut ids = std::collections::HashSet::new();
        for preset in &presets {
            assert!(ids.insert(preset.id.clone()), "duplicate preset id {}", preset.id);
            assert!(preset.base_url.starts_with("http://") || preset.base_url.starts_with("https://"));
            assert!(SUPPORTED_APIS.contains(&preset.api.as_str()));
            assert!(!preset.models.is_empty());
            assert!(preset.models.iter().all(|model| !model.model_id.is_empty()));
        }
    }

    #[test]
    fn runtime_fingerprint_tracks_connection_and_model_fields() {
        let mut model = ResolvedModel {
            provider_id: "p".into(),
            provider_name: "P".into(),
            model_row_id: "m".into(),
            model_id: "gpt".into(),
            name: "GPT".into(),
            api: "openai-completions".into(),
            base_url: "https://example.test/v1".into(),
            api_key: Some("key".into()),
            auth_type: "api_key".into(),
            auth_version: 0,
            oauth_token_hash: None,
            auth: AuthResolution::default(),
            headers: BTreeMap::new(),
            compat: None,
            thinking_level_map: None,
            reasoning: false,
            input: vec!["text".into()],
            context_window: 32768,
            max_tokens: 8192,
            fingerprint: String::new(),
        };
        model.fingerprint = fingerprint(&model);
        let baseline = model.fingerprint.clone();

        model.base_url = "https://other.test/v1".into();
        model.fingerprint = fingerprint(&model);
        assert_ne!(baseline, model.fingerprint);

        model.base_url = "https://example.test/v1".into();
        model.api_key = Some("other-key".into());
        model.fingerprint = fingerprint(&model);
        assert_ne!(baseline, model.fingerprint);

        model.api_key = Some("key".into());
        model.max_tokens = 4096;
        model.fingerprint = fingerprint(&model);
        assert_ne!(baseline, model.fingerprint);
    }

    #[tokio::test]
    async fn provider_key_update_is_tri_state() {
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("OpenAI", Some("sk-secret-1234")), "admin")
            .await
            .unwrap();

        let kept = update_provider(
            &pool,
            &provider.id,
            ProviderUpdate {
                name: Some("OpenAI renamed".to_string()),
                api: None,
                base_url: None,
                api_key: None,
                headers: None,
                compat: None,
                is_enabled: None,
                sort_order: None,
            },
            "admin",
        )
        .await
        .unwrap();
        assert!(kept.api_key_set);

        let cleared = update_provider(
            &pool,
            &provider.id,
            ProviderUpdate {
                name: None,
                api: None,
                base_url: None,
                api_key: Some(String::new()),
                headers: None,
                compat: None,
                is_enabled: None,
                sort_order: None,
            },
            "admin",
        )
        .await
        .unwrap();
        assert!(!cleared.api_key_set);
        assert_eq!(cleared.api_key_hint, None);
    }

    #[tokio::test]
    async fn model_default_is_unique_and_catalog_hides_disabled_items() {
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("OpenAI", None), "admin")
            .await
            .unwrap();
        let first = create_model(&pool, &provider.id, model_input("gpt-a", false), "admin")
            .await
            .unwrap();
        let second = create_model(&pool, &provider.id, model_input("gpt-b", false), "admin")
            .await
            .unwrap();
        set_default_model(&pool, &first.id).await.unwrap();
        set_default_model(&pool, &second.id).await.unwrap();

        let defaults: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM llm_models WHERE is_default = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(defaults, 1);

        let visible = catalog(&pool).await.unwrap();
        assert_eq!(visible.providers.len(), 1);
        assert_eq!(visible.providers[0].models.len(), 2);

        update_provider(
            &pool,
            &provider.id,
            ProviderUpdate {
                name: None,
                api: None,
                base_url: None,
                api_key: None,
                headers: None,
                compat: None,
                is_enabled: Some(false),
                sort_order: None,
            },
            "admin",
        )
        .await
        .unwrap();
        let visible = catalog(&pool).await.unwrap();
        assert!(visible.providers.is_empty());
    }

    #[tokio::test]
    async fn session_model_resolves_explicit_choice_and_falls_back_when_deleted() {
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("OpenAI", Some("sk-test")), "admin")
            .await
            .unwrap();
        let model = create_model(&pool, &provider.id, model_input("gpt-a", false), "admin")
            .await
            .unwrap();

        let selection = resolve_session_model(&pool, None, Some(&model.model_id))
            .await
            .unwrap();
        assert_eq!(selection.model.model_row_id, model.id);
        assert!(!selection.fallback);

        delete_model(&pool, &model.id).await.unwrap();
        let fallback = resolve_session_model(&pool, None, Some("gpt-a"))
            .await
            .unwrap();
        assert!(fallback.fallback, "missing session model must flag fallback");
        assert!(fallback.model.model_id != "gpt-a");
    }

    #[tokio::test]
    async fn session_model_marks_fallback_for_deleted_provider_model() {
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("OpenAI", Some("sk-test")), "admin")
            .await
            .unwrap();
        let model = create_model(&pool, &provider.id, model_input("gpt-a", false), "admin")
            .await
            .unwrap();
        let other = create_model(&pool, &provider.id, model_input("gpt-b", false), "admin")
            .await
            .unwrap();
        set_default_model(&pool, &other.id).await.unwrap();

        let exact = resolve_session_model(
            &pool,
            Some(&provider.id),
            Some(&model.model_id),
        )
        .await
        .unwrap();
        assert!(!exact.fallback);
        assert_eq!(exact.model.model_id, "gpt-a");

        let missing = resolve_session_model(
            &pool,
            Some(&provider.id),
            Some("does-not-exist"),
        )
        .await
        .unwrap();
        assert!(missing.fallback);
        assert_eq!(missing.model.model_id, "gpt-b");
    }

    #[tokio::test]
    async fn deleting_a_provider_cascades_to_models() {
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("OpenAI", None), "admin")
            .await
            .unwrap();
        create_model(&pool, &provider.id, model_input("gpt-a", false), "admin")
            .await
            .unwrap();
        delete_provider(&pool, &provider.id).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM llm_models")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    fn provider_patch() -> ProviderUpdate {
        ProviderUpdate {
            name: None,
            api: None,
            base_url: None,
            api_key: None,
            headers: None,
            compat: None,
            is_enabled: None,
            sort_order: None,
        }
    }

    #[tokio::test]
    async fn migration_0016_backfills_and_reverses() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::query("PRAGMA foreign_keys = ON")
            .execute(&pool)
            .await
            .unwrap();
        let migrations_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut files: Vec<_> = std::fs::read_dir(&migrations_dir)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                name.ends_with(".up.sql") && !name.starts_with("0016_")
            })
            .collect();
        files.sort();
        for file in files {
            let sql = std::fs::read_to_string(&file).unwrap();
            sqlx::raw_sql(&sql)
                .execute(&pool)
                .await
                .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        }
        sqlx::query(
            "INSERT INTO llm_providers (id, name, api, base_url, api_key, is_enabled) \
             VALUES ('p_key', 'Key', 'openai-completions', 'https://e.test/v1', 'sk-secret', 1), \
                    ('p_none', 'None', 'openai-completions', 'http://127.0.0.1:9/v1', NULL, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO llm_models \
             (id, provider_id, model_id, name, context_window, reasoning, input_json, is_enabled) \
             VALUES ('m1', 'p_key', 'gpt', 'GPT', 128000, 1, '[\"text\",\"image\"]', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();

        let up = include_str!("../migrations/0016_model_provider_auth.up.sql");
        sqlx::raw_sql(up).execute(&pool).await.unwrap();
        let key_auth: String =
            sqlx::query_scalar("SELECT auth_type FROM llm_providers WHERE id = 'p_key'")
                .fetch_one(&pool)
                .await
                .unwrap();
        let none_auth: String =
            sqlx::query_scalar("SELECT auth_type FROM llm_providers WHERE id = 'p_none'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(key_auth, AUTH_TYPE_API_KEY);
        assert_eq!(none_auth, AUTH_TYPE_NONE);
        let overrides_json: String =
            sqlx::query_scalar("SELECT metadata_overrides_json FROM llm_models WHERE id = 'm1'")
                .fetch_one(&pool)
                .await
                .unwrap();
        let overrides = parse_metadata_overrides(&overrides_json);
        for field in ["name", "reasoning", "input", "context_window"] {
            assert!(overrides.contains(field), "missing override {field}: {overrides_json}");
        }
        assert!(!overrides.contains("max_tokens"));

        let down = include_str!("../migrations/0016_model_provider_auth.down.sql");
        sqlx::raw_sql(down).execute(&pool).await.unwrap();
        let tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
             AND name IN ('llm_provider_oauth', 'llm_provider_refresh')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(tables, 0);
        let provider_columns: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM pragma_table_info('llm_providers')")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(provider_columns.iter().all(|(name,)| name != "auth_type" && name != "auth_version"));
        let model_columns: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM pragma_table_info('llm_models')")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(model_columns.iter().all(|(name,)| name != "metadata_overrides_json"));

        sqlx::raw_sql(up).execute(&pool).await.unwrap();
        let key_auth: String =
            sqlx::query_scalar("SELECT auth_type FROM llm_providers WHERE id = 'p_key'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(key_auth, AUTH_TYPE_API_KEY);
    }

    #[tokio::test]
    async fn oauth_credential_storage_roundtrip_aad_and_cascade() {
        let store = SecretStore::from_key_bytes([7u8; 32]);
        let credential = json!({
            "access_token": "oauth-access-secret",
            "refresh_token": "oauth-refresh-secret",
            "token_type": "Bearer",
        });
        let ciphertext = encrypt_oauth_credential_with(&store, "p1", &credential).unwrap();
        assert!(ciphertext.starts_with("v1:"));
        assert!(!ciphertext.contains("oauth-access-secret"));
        assert_eq!(
            decrypt_oauth_credential_with(&store, "p1", &ciphertext).unwrap(),
            credential
        );
        assert!(decrypt_oauth_credential_with(&store, "p2", &ciphertext).is_err());

        let pool = test_pool().await;
        let provider = create_provider(
            &pool,
            provider_input("OAuth Provider", Some("sk-old-key")),
            "admin",
        )
        .await
        .unwrap();
        save_provider_oauth_credential_with_store(
            &store,
            &pool,
            &provider.id,
            &credential,
            Some(now_ms() + 60_000),
            Some("alice@example.com"),
        )
        .await
        .unwrap();
        let stored: String =
            sqlx::query_scalar("SELECT credential_ciphertext FROM llm_provider_oauth WHERE provider_id = ?")
                .bind(&provider.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!stored.contains("oauth-access-secret"));
        let record = read_provider_oauth_credential_with_store(&store, &pool, &provider.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.credential, credential);
        assert_eq!(record.account_label.as_deref(), Some("alice@example.com"));

        let view = load_provider_view(&pool, &provider.id).await.unwrap().unwrap();
        assert_eq!(view.auth_type, AUTH_TYPE_OAUTH);
        assert!(!view.api_key_set);
        assert!(view.oauth_connected);
        assert_eq!(view.oauth_status, OAUTH_STATUS_CONNECTED);
        assert_eq!(view.oauth_label.as_deref(), Some("alice@example.com"));
        let body = serde_json::to_string(&view).unwrap();
        assert!(!body.contains("oauth-access-secret"));
        assert!(!body.contains("oauth-refresh-secret"));
        assert!(!body.contains(&stored));

        record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();
        delete_provider(&pool, &provider.id).await.unwrap();
        let oauth_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_provider_oauth WHERE provider_id = ?")
                .bind(&provider.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let refresh_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_provider_refresh WHERE provider_id = ?")
                .bind(&provider.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((oauth_count, refresh_count), (0, 0));
    }

    #[tokio::test]
    async fn auth_switches_bump_version_and_fingerprint() {
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("OpenAI", Some("sk-old-key")), "admin")
            .await
            .unwrap();
        let model = create_model(&pool, &provider.id, model_input("gpt-a", false), "admin")
            .await
            .unwrap();
        let initial = resolve_model_choice(&pool, Some(&model.id)).await.unwrap().model;
        assert_eq!(initial.auth_type, AUTH_TYPE_API_KEY);
        assert_eq!(initial.api_key.as_deref(), Some("sk-old-key"));
        let initial_version = initial.auth_version;

        let credential = json!({
            "access_token": "oauth-access-1",
            "refresh_token": "oauth-refresh-1",
        });
        save_provider_oauth_credential(
            &pool,
            &provider.id,
            &credential,
            Some(now_ms() + 60_000),
            Some("work"),
        )
        .await
        .unwrap();
        let view = load_provider_view(&pool, &provider.id).await.unwrap().unwrap();
        assert_eq!(view.auth_type, AUTH_TYPE_OAUTH);
        assert!(!view.api_key_set);
        assert!(view.oauth_connected);
        let oauth_model = resolve_model_choice(&pool, Some(&model.id)).await.unwrap().model;
        assert_eq!(oauth_model.auth_type, AUTH_TYPE_OAUTH);
        assert_eq!(oauth_model.api_key, None);
        assert!(oauth_model.oauth_token_hash.is_some());
        assert_eq!(oauth_model.auth_version, initial_version + 1);
        assert_ne!(initial.fingerprint, oauth_model.fingerprint);
        assert!(!oauth_model.fingerprint.contains("oauth-access-1"));
        assert!(!oauth_model.fingerprint.contains("oauth-refresh-1"));
        assert_ne!(
            oauth_model.oauth_token_hash.as_deref(),
            Some("oauth-access-1")
        );

        let mut patch = provider_patch();
        patch.name = Some("Renamed".into());
        let renamed = update_provider(&pool, &provider.id, patch, "admin")
            .await
            .unwrap();
        assert_eq!(renamed.auth_type, AUTH_TYPE_OAUTH);
        assert!(renamed.oauth_connected);
        let still = resolve_model_choice(&pool, Some(&model.id)).await.unwrap().model;
        assert_eq!(still.auth_version, oauth_model.auth_version);
        assert_eq!(still.fingerprint, oauth_model.fingerprint);
        let oauth_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_provider_oauth WHERE provider_id = ?")
                .bind(&provider.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(oauth_rows, 1);

        let mut patch = provider_patch();
        patch.api_key = Some("sk-new-key".into());
        let switched = update_provider(&pool, &provider.id, patch, "admin")
            .await
            .unwrap();
        assert_eq!(switched.auth_type, AUTH_TYPE_API_KEY);
        assert!(switched.api_key_set);
        assert!(!switched.oauth_connected);
        let oauth_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_provider_oauth WHERE provider_id = ?")
                .bind(&provider.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(oauth_rows, 0);
        let key_model = resolve_model_choice(&pool, Some(&model.id)).await.unwrap().model;
        assert_eq!(key_model.auth_type, AUTH_TYPE_API_KEY);
        assert_eq!(key_model.api_key.as_deref(), Some("sk-new-key"));
        assert_eq!(key_model.auth_version, oauth_model.auth_version + 1);
        assert_ne!(key_model.fingerprint, oauth_model.fingerprint);

        let mut patch = provider_patch();
        patch.api_key = Some(String::new());
        let cleared = update_provider(&pool, &provider.id, patch, "admin")
            .await
            .unwrap();
        assert_eq!(cleared.auth_type, AUTH_TYPE_NONE);
        assert!(!cleared.api_key_set);
        let none_model = resolve_model_choice(&pool, Some(&model.id)).await.unwrap().model;
        assert_eq!(none_model.auth_type, AUTH_TYPE_NONE);
        assert_eq!(none_model.api_key, None);
        assert_eq!(none_model.auth_version, key_model.auth_version + 1);
        assert_ne!(none_model.fingerprint, key_model.fingerprint);

        let mut patch = provider_patch();
        patch.name = Some("Unchanged auth".into());
        let updated = update_provider(&pool, &provider.id, patch, "admin")
            .await
            .unwrap();
        assert_eq!(updated.auth_type, AUTH_TYPE_NONE);
        let after = resolve_model_choice(&pool, Some(&model.id)).await.unwrap().model;
        assert_eq!(after.auth_version, none_model.auth_version);
    }

    #[tokio::test]
    async fn logout_clears_oauth_and_requires_reauth() {
        let store = SecretStore::from_key_bytes([13u8; 32]);
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("OpenAI", None), "admin")
            .await
            .unwrap();
        let model = create_model(&pool, &provider.id, model_input("gpt-a", false), "admin")
            .await
            .unwrap();
        let credential = json!({"access_token": "oauth-access-logout"});
        save_provider_oauth_credential_with_store(
            &store,
            &pool,
            &provider.id,
            &credential,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(delete_provider_oauth_credential(&pool, &provider.id)
            .await
            .unwrap());
        let view = load_provider_view(&pool, &provider.id).await.unwrap().unwrap();
        assert_eq!(view.auth_type, AUTH_TYPE_NONE);
        assert!(!view.oauth_connected);
        assert_eq!(view.oauth_status, OAUTH_STATUS_DISCONNECTED);
        let oauth_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_provider_oauth WHERE provider_id = ?")
                .bind(&provider.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(oauth_rows, 0);
        let resolved = resolve_model_choice(&pool, Some(&model.id)).await.unwrap().model;
        assert_eq!(resolved.auth_type, AUTH_TYPE_NONE);
        assert_eq!(resolved.api_key, None);
    }

    #[tokio::test]
    async fn refresh_state_tracks_backoff_success_and_invalidation() {
        let pool = test_pool().await;
        let first = create_provider(&pool, provider_input("First", None), "admin")
            .await
            .unwrap();
        let second = create_provider(&pool, provider_input("Second", None), "admin")
            .await
            .unwrap();
        let base = 1_000_000i64;
        let failure = record_provider_refresh_failure(
            &pool,
            &first.id,
            "upstream failed password=secret-value",
            base,
        )
        .await
        .unwrap();
        assert_eq!(failure.failures, 1);
        assert_eq!(failure.last_attempt_at, Some(base));
        assert_eq!(failure.last_success_at, None);
        assert_eq!(failure.backoff_until, Some(base + 5 * 60 * 1000));
        assert_eq!(failure.last_error.as_deref(), Some("upstream failed password=***"));
        let failure = record_provider_refresh_failure(&pool, &first.id, "again", base + 1_000)
            .await
            .unwrap();
        assert_eq!(failure.failures, 2);
        assert_eq!(failure.backoff_until, Some(base + 1_000 + 10 * 60 * 1000));
        for index in 0..10 {
            let state = record_provider_refresh_failure(
                &pool,
                &first.id,
                "still failing",
                base + 2_000 + index * 1_000,
            )
            .await
            .unwrap();
            if index == 9 {
                assert_eq!(state.failures, 12);
                assert_eq!(state.backoff_until, Some(base + 11_000 + REFRESH_BACKOFF_MAX_MS));
            }
        }
        assert_eq!(refresh_backoff_ms(1), REFRESH_BACKOFF_BASE_MS);
        assert_eq!(refresh_backoff_ms(2), REFRESH_BACKOFF_BASE_MS * 2);
        assert_eq!(refresh_backoff_ms(100), REFRESH_BACKOFF_MAX_MS);
        let success = record_provider_refresh_success(&pool, &first.id, base + 20_000)
            .await
            .unwrap();
        assert_eq!(success.failures, 0);
        assert_eq!(success.backoff_until, None);
        assert_eq!(success.last_error, None);
        assert_eq!(success.last_success_at, Some(base + 20_000));
        assert_eq!(
            read_provider_refresh_state(&pool, &first.id).await.unwrap(),
            Some(success)
        );

        record_provider_refresh_success(&pool, &second.id, base)
            .await
            .unwrap();
        invalidate_provider_refresh(&pool, &first.id).await.unwrap();
        assert!(read_provider_refresh_state(&pool, &first.id).await.unwrap().is_none());
        assert!(read_provider_refresh_state(&pool, &second.id).await.unwrap().is_some());
        invalidate_all_provider_refresh(&pool).await.unwrap();
        assert!(read_provider_refresh_state(&pool, &second.id).await.unwrap().is_none());

        assert_eq!(
            provider_refresh_ttl_ms("custom", "http://127.0.0.1:11434/v1"),
            5 * 60 * 1000
        );
        assert_eq!(
            provider_refresh_ttl_ms("custom", "http://[::1]:8080/v1"),
            5 * 60 * 1000
        );
        assert_eq!(
            provider_refresh_ttl_ms("openrouter", "https://openrouter.ai/api/v1"),
            3 * 60 * 60 * 1000
        );
        assert_eq!(provider_refresh_ttl_ms("anthropic", "https://api.anthropic.com"), 12 * 60 * 60 * 1000);
        assert_eq!(
            provider_refresh_ttl_ms("custom", "https://custom.example/v1"),
            60 * 60 * 1000
        );
    }

    #[test]
    fn metadata_override_helpers_protect_fields() {
        let raw = r#"{"name":true,"context_window":true,"reasoning":false}"#;
        let parsed = parse_metadata_overrides(raw);
        assert!(parsed.contains("name"));
        assert!(parsed.contains("context_window"));
        assert!(!parsed.contains("reasoning"));
        assert!(parse_metadata_overrides("not json").is_empty());

        let updated = set_metadata_overrides(raw, &["max_tokens"]);
        let updated = parse_metadata_overrides(&updated);
        assert!(updated.contains("name"));
        assert!(updated.contains("max_tokens"));
        let cleared = clear_metadata_overrides(raw, &["name", "missing"]);
        let cleared = parse_metadata_overrides(&cleared);
        assert!(!cleared.contains("name"));
        assert!(cleared.contains("context_window"));

        let current = json!({
            "name": "Old",
            "context_window": 1000,
            "max_tokens": 100,
        });
        let candidate = json!({
            "name": "New",
            "context_window": 2000,
            "max_tokens": 500,
        });
        let merged = merge_metadata_with_overrides(&current, &candidate, raw);
        assert_eq!(merged["name"], "Old");
        assert_eq!(merged["context_window"], 1000);
        assert_eq!(merged["max_tokens"], 500);
    }

    #[tokio::test]
    async fn model_update_records_explicit_metadata_overrides() {
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("OpenAI", None), "admin")
            .await
            .unwrap();
        let model = create_model(&pool, &provider.id, model_input("gpt-a", false), "admin")
            .await
            .unwrap();
        update_model(
            &pool,
            &model.id,
            ModelUpdate {
                model_id: None,
                name: Some("Custom Name".into()),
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
                is_enabled: None,
                sort_order: None,
            },
            "admin",
        )
        .await
        .unwrap();
        let overrides: String =
            sqlx::query_scalar("SELECT metadata_overrides_json FROM llm_models WHERE id = ?")
                .bind(&model.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let overrides = parse_metadata_overrides(&overrides);
        assert!(overrides.contains("name"));
        assert!(!overrides.contains("context_window"));
    }

    use std::sync::{Arc, Mutex};

    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[derive(Clone)]
    struct MockModelsState {
        status: u16,
        body: String,
        delay: Duration,
        captured_auth: Arc<Mutex<Vec<Option<String>>>>,
    }

    async fn mock_models_handler(
        axum::extract::State(state): axum::extract::State<MockModelsState>,
        headers: HeaderMap,
    ) -> impl axum::response::IntoResponse {
        if !state.delay.is_zero() {
            tokio::time::sleep(state.delay).await;
        }
        if let Ok(mut guard) = state.captured_auth.lock() {
            guard.push(
                headers
                    .get("authorization")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string),
            );
        }
        let status = StatusCode::from_u16(state.status).unwrap_or(StatusCode::OK);
        (
            status,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            state.body.clone(),
        )
    }

    async fn spawn_models_server(
        status: u16,
        body: impl Into<String>,
        delay: Duration,
    ) -> (String, Arc<Mutex<Vec<Option<String>>>>) {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let state = MockModelsState {
            status,
            body: body.into(),
            delay,
            captured_auth: captured.clone(),
        };
        let app = axum::Router::new()
            .route("/v1/models", axum::routing::get(mock_models_handler))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/v1"), captured)
    }

    fn base_connect_request(name: &str, api: &str, base_url: &str) -> ConnectRequest {
        ConnectRequest {
            intent: Some("custom".to_string()),
            provider_id: None,
            provider_name: None,
            name: Some(name.to_string()),
            api: Some(api.to_string()),
            base_url: Some(base_url.to_string()),
            auth: None,
            models: None,
            baseline: None,
            headers: None,
            compat: None,
            discover: Some(false),
        }
    }

    fn connect_model(model_id: &str) -> ConnectModelInput {
        ConnectModelInput {
            model_id: Some(model_id.to_string()),
            ..Default::default()
        }
    }

    async fn count_rows(pool: &DbPool, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn call_llm_app(
        app: &axum::Router,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        let body = match body {
            Some(value) => Body::from(value.to_string()),
            None => Body::empty(),
        };
        let response = app
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    #[test]
    fn base_url_normalization_is_strict_and_preserves_path() {
        assert_eq!(
            normalize_base_url_strict("HTTP://Example.COM:80/A/B/").unwrap(),
            "http://example.com/A/B"
        );
        assert_eq!(
            normalize_base_url_strict("https://Example.COM:443").unwrap(),
            "https://example.com"
        );
        assert_eq!(
            normalize_base_url_strict("http://127.0.0.1:11434/v1/").unwrap(),
            "http://127.0.0.1:11434/v1"
        );
        assert_eq!(
            normalize_base_url_strict("https://[::1]:8080/v1/").unwrap(),
            "https://[::1]:8080/v1"
        );
        assert_eq!(
            normalize_base_url_strict("https://example.com:8443/Path/Sub/").unwrap(),
            "https://example.com:8443/Path/Sub"
        );
        for invalid in [
            "",
            "api.example.com/v1",
            "ftp://example.com",
            "http://",
            "http:///v1",
            "http://user:pass@example.com/v1",
            "http://example.com/v1?x=1",
            "http://example.com/v1#frag",
            " http://example.com/v1",
            "http://example.com/a b",
            "http://example.com/\n",
            "http://example.com:0",
            "http://example.com:70000",
            "http://example.com:abc",
            "http://exa\\mple.com",
        ] {
            assert!(
                normalize_base_url_strict(invalid).is_err(),
                "expected invalid URL: {invalid:?}"
            );
        }
    }

    #[test]
    fn api_and_endpoints_cover_all_three_protocols() {
        for api in SUPPORTED_APIS {
            assert!(validate_supported_api(api).is_ok());
            assert_eq!(validate_api_value(api).unwrap(), *api);
        }
        assert!(validate_supported_api("gemini").is_err());
        assert!(validate_api_value("").is_err());
        assert!(validate_api_value("openai").is_err());

        assert_eq!(
            normalize_base_url("anthropic-messages", "HTTPS://API.Anthropic.COM:443/v1/"),
            "https://api.anthropic.com"
        );
        assert_eq!(
            models_endpoint("anthropic-messages", "https://api.anthropic.com/v1"),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            messages_endpoint("anthropic-messages", "https://api.anthropic.com/v1"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            models_endpoint("openai-completions", "https://example.test/v1/"),
            "https://example.test/v1/models"
        );
        assert_eq!(
            messages_endpoint("openai-completions", "https://example.test/v1/"),
            "https://example.test/v1/chat/completions"
        );
        assert_eq!(
            models_endpoint("openai-responses", "https://example.test/v1"),
            "https://example.test/v1/models"
        );
        assert_eq!(
            messages_endpoint("openai-responses", "https://example.test/v1"),
            "https://example.test/v1/responses"
        );
    }

    #[test]
    fn model_entry_validation_rejects_invalid_entries() {
        let valid = model_insert_params(&ModelCreate {
            model_id: "m1".into(),
            name: Some("Model".into()),
            api: Some("openai-responses".into()),
            base_url: Some("HTTPS://Example.test:443/v1/".into()),
            reasoning: Some(true),
            input: Some(vec!["text".into(), "image".into()]),
            input_limits: Some(json!({"text": 1000})),
            context_window: Some(128000),
            max_tokens: Some(8192),
            cost: Some(CostInput {
                input: Some(1.0),
                output: Some(2.0),
                cache_read: Some(0.1),
                cache_write: Some(0.2),
            }),
            cost_tiers: None,
            headers: None,
            compat: None,
            thinking_level_map: None,
            is_enabled: Some(true),
            sort_order: None,
        });
        assert!(valid.is_ok());
        let invalid_inputs = [
            ModelCreate {
                model_id: "  ".into(),
                ..ModelCreate::default_for_test()
            },
            ModelCreate {
                model_id: "m1".into(),
                api: Some("bad-api".into()),
                ..ModelCreate::default_for_test()
            },
            ModelCreate {
                model_id: "m1".into(),
                base_url: Some("ftp://example.test".into()),
                ..ModelCreate::default_for_test()
            },
            ModelCreate {
                model_id: "m1".into(),
                input: Some(vec!["audio".into()]),
                ..ModelCreate::default_for_test()
            },
            ModelCreate {
                model_id: "m1".into(),
                context_window: Some(0),
                ..ModelCreate::default_for_test()
            },
            ModelCreate {
                model_id: "m1".into(),
                cost: Some(CostInput {
                    input: Some(1.0),
                    output: None,
                    cache_read: None,
                    cache_write: None,
                }),
                ..ModelCreate::default_for_test()
            },
        ];
        for input in invalid_inputs {
            assert!(model_insert_params(&input).is_err(), "input should fail: {input:?}");
        }
    }

    impl ModelCreate {
        fn default_for_test() -> Self {
            Self {
                model_id: String::new(),
                name: None,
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
    }

    #[test]
    fn provider_presets_expose_auth_methods_from_registry() {
        let registered = [
            "anthropic",
            "github-copilot",
            "openai",
            "openrouter",
            "xai",
            "kimi-coding",
            "meta",
        ];
        let presets = provider_presets_with_auth();
        assert!(!presets.is_empty());
        for preset in &presets {
            let value = serde_json::to_value(preset).unwrap();
            if registered.contains(&preset.id.as_str()) {
                assert_eq!(preset.auth_methods, vec!["apiKey", "oauth"]);
                assert!(preset.oauth_label.is_some());
                assert_eq!(value["authMethods"], json!(["apiKey", "oauth"]));
                assert!(value.get("oauthLabel").is_some());
            } else {
                assert_eq!(preset.auth_methods, vec!["apiKey"]);
                assert!(preset.oauth_label.is_none());
                assert_eq!(value["authMethods"], json!(["apiKey"]));
                assert!(value.get("oauthLabel").is_none());
            }
        }
        for provider_id in registered {
            let meta = provider_auth_metadata(provider_id);
            assert_eq!(meta.auth_methods, vec!["apiKey", "oauth"]);
            assert!(meta.oauth_label.is_some());
        }
        let adapters = [ProviderOAuthAdapterRegistration::new(
            "anthropic",
            Some("Claude account"),
        )];
        let meta = provider_auth_metadata_for("anthropic", &adapters);
        assert_eq!(meta.auth_methods, vec!["apiKey", "oauth"]);
        assert_eq!(meta.oauth_label, Some("Claude account"));
        let oauth_only = [ProviderOAuthAdapterRegistration::oauth_only(
            "oauth-only",
            None,
        )];
        let meta = provider_auth_metadata_for("oauth-only", &oauth_only);
        assert_eq!(meta.auth_methods, vec!["oauth"]);
        assert!(meta.oauth_label.is_none());
        assert_eq!(
            provider_auth_metadata_for("openai", &adapters).auth_methods,
            vec!["apiKey"]
        );
    }

    #[tokio::test]
    async fn stateless_discover_success_is_read_only_and_sanitized() {
        let pool = test_pool().await;
        let (base, captured) = spawn_models_server(
            200,
            r#"{"data":[{"id":"gpt-a","display_name":"GPT A","context_length":128000},{"id":"models/gpt-b"}]}"#,
            Duration::ZERO,
        )
        .await;
        let response = discover_provider_models_with_timeout(
            &pool,
            DiscoverProviderRequest {
                base_url: Some(format!("{base}/")),
                api: Some("openai-completions".into()),
                api_key: Some("sk-secret-123456".into()),
                ..Default::default()
            },
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        let models = response["models"].as_array().unwrap();
        assert_eq!(models.len(), 2);
        assert!(models.iter().any(|model| model["model_id"] == "gpt-a"));
        assert!(models.iter().any(|model| model["model_id"] == "gpt-b"));
        assert_eq!(
            response["endpoint"],
            format!("{}/models", base.trim_end_matches('/'))
        );
        assert!(!response.to_string().contains("sk-secret-123456"));
        assert_eq!(count_rows(&pool, "llm_providers").await, 0);
        assert_eq!(count_rows(&pool, "llm_models").await, 0);
        {
            let headers = captured.lock().unwrap();
            assert_eq!(headers[0].as_deref(), Some("Bearer sk-secret-123456"));
        }
        let missing = discover_provider_models_with_timeout(
            &pool,
            DiscoverProviderRequest {
                base_url: Some("ftp://invalid".into()),
                api: Some("openai-completions".into()),
                ..Default::default()
            },
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert_eq!(missing.0, StatusCode::BAD_REQUEST);
        assert_eq!(missing.1["error"], "validation_error");
    }

    #[tokio::test]
    async fn stateless_discover_resolves_existing_provider_auth() {
        let pool = test_pool().await;
        let provider = create_provider(
            &pool,
            provider_input("Existing Key", Some("sk-existing-secret")),
            "admin",
        )
        .await
        .unwrap();
        let (base, captured) = spawn_models_server(
            200,
            r#"{"data":[{"id":"gpt-a"}]}"#,
            Duration::ZERO,
        )
        .await;
        let response = discover_provider_models_with_timeout(
            &pool,
            DiscoverProviderRequest {
                base_url: Some(base.clone()),
                api: Some("openai-completions".into()),
                provider_id: Some(provider.id.clone()),
                ..Default::default()
            },
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(response["models"].as_array().unwrap().len(), 1);
        assert_eq!(
            captured.lock().unwrap()[0].as_deref(),
            Some("Bearer sk-existing-secret")
        );
        assert!(!response.to_string().contains("sk-existing-secret"));

        let oauth_provider = create_provider(&pool, provider_input("Existing OAuth", None), "admin")
            .await
            .unwrap();
        save_provider_oauth_credential(
            &pool,
            &oauth_provider.id,
            &json!({"access_token":"oauth-access-secret","refresh_token":"oauth-refresh-secret"}),
            Some(now_ms() + 60_000),
            Some("work"),
        )
        .await
        .unwrap();
        let response = discover_provider_models_with_timeout(
            &pool,
            DiscoverProviderRequest {
                base_url: Some(base.clone()),
                api: Some("openai-completions".into()),
                provider_id: Some(oauth_provider.id.clone()),
                ..Default::default()
            },
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(
            captured.lock().unwrap()[1].as_deref(),
            Some("Bearer oauth-access-secret")
        );
        let body = response.to_string();
        assert!(!body.contains("oauth-access-secret"));
        assert!(!body.contains("oauth-refresh-secret"));
    }

    #[tokio::test]
    async fn stateless_discover_errors_timeout_oversize_and_invalid_json() {
        let pool = test_pool().await;
        let key = "sk-super-secret-key-999";

        let (base, _) = spawn_models_server(
            401,
            format!(r#"{{"error":"invalid api key {key}"}}"#),
            Duration::ZERO,
        )
        .await;
        let (status, Json(body)) = discover_provider_models_with_timeout(
            &pool,
            DiscoverProviderRequest {
                base_url: Some(base),
                api: Some("openai-completions".into()),
                api_key: Some(key.into()),
                ..Default::default()
            },
            Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(!body.to_string().contains(key));
        assert!(body["detail"].as_str().unwrap().contains("HTTP 401"));

        let (base, _) = spawn_models_server(200, r#"{"data":[]}"#, Duration::from_millis(400)).await;
        let (status, Json(body)) = discover_provider_models_with_timeout(
            &pool,
            DiscoverProviderRequest {
                base_url: Some(base),
                api: Some("openai-completions".into()),
                api_key: Some(key.into()),
                ..Default::default()
            },
            Duration::from_millis(80),
        )
        .await
        .unwrap_err();
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(!body.to_string().contains(key));
        assert!(body["detail"].as_str().unwrap().contains("timed out"));

        let oversized = "x".repeat(MAX_DISCOVERY_BODY_BYTES + 128);
        let (base, _) = spawn_models_server(200, oversized, Duration::ZERO).await;
        let (status, Json(body)) = discover_provider_models_with_timeout(
            &pool,
            DiscoverProviderRequest {
                base_url: Some(base),
                api: Some("openai-completions".into()),
                api_key: Some(key.into()),
                ..Default::default()
            },
            Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(!body.to_string().contains(key));
        assert!(body["detail"].as_str().unwrap().contains("too large"));

        let (base, _) = spawn_models_server(200, "not json", Duration::ZERO).await;
        let (status, Json(body)) = discover_provider_models_with_timeout(
            &pool,
            DiscoverProviderRequest {
                base_url: Some(base),
                api: Some("openai-completions".into()),
                api_key: Some(key.into()),
                ..Default::default()
            },
            Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(!body.to_string().contains(key));
        assert!(body["detail"].as_str().unwrap().contains("invalid JSON"));
    }

    #[tokio::test]
    async fn connect_creates_catalog_baseline_and_merges_idempotently() {
        let pool = test_pool().await;
        let preset = provider_presets()
            .into_iter()
            .find(|provider| provider.id == "together")
            .unwrap();
        let input = ConnectRequest {
            intent: Some("recommended".into()),
            provider_id: Some("together".into()),
            name: Some("Together".into()),
            api: Some(preset.api.clone()),
            base_url: Some(preset.base_url.clone()),
            baseline: Some("catalog".into()),
            auth: Some(json!({"method":"none"})),
            discover: Some(false),
            ..Default::default()
        };
        let created = connect_provider(&pool, input.clone(), "admin").await.unwrap();
        assert_eq!(created["status"], "created");
        let provider_id = created["providerId"].as_str().unwrap().to_string();
        let total = preset.models.len();
        assert_eq!(created["summary"]["baselineImported"], total);
        assert_eq!(created["summary"]["totalCount"], total);
        assert_eq!(created["summary"]["enabledCount"], total);
        assert_eq!(created["summary"]["authMethod"], "none");
        assert_eq!(
            created["summary"]["defaultModel"]["modelId"],
            preset.models[0].model_id
        );
        assert_eq!(created["summary"]["defaultModel"]["autoSet"], true);
        assert_eq!(created["provider"]["models"].as_array().unwrap().len(), total);

        let first_model_id = preset.models[0].model_id.clone();
        sqlx::query(
            "UPDATE llm_models SET name = 'Custom Model', context_window = 1234 \
             WHERE provider_id = ? AND model_id = ?",
        )
        .bind(&provider_id)
        .bind(&first_model_id)
        .execute(&pool)
        .await
        .unwrap();
        record_provider_refresh_success(&pool, &provider_id, now_ms())
            .await
            .unwrap();
        let revision = llm_cache_revision();

        let merged_input = ConnectRequest {
            name: Some("Different Name".into()),
            auth: None,
            provider_id: None,
            ..input
        };
        let merged = connect_provider(&pool, merged_input, "admin").await.unwrap();
        assert_eq!(merged["status"], "merged");
        assert_eq!(merged["providerId"], provider_id);
        assert_eq!(merged["provider"]["name"], "Together");
        assert_eq!(merged["summary"]["baselineImported"], 0);
        assert_eq!(merged["summary"]["totalCount"], total);
        assert_eq!(merged["summary"]["defaultModel"]["autoSet"], false);
        let custom: (Option<String>, Option<i64>) = sqlx::query_as(
            "SELECT name, context_window FROM llm_models WHERE provider_id = ? AND model_id = ?",
        )
        .bind(&provider_id)
        .bind(&first_model_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(custom.0.as_deref(), Some("Custom Model"));
        assert_eq!(custom.1, Some(1234));
        assert_eq!(count_rows(&pool, "llm_providers").await, 1);
        assert!(read_provider_refresh_state(&pool, &provider_id)
            .await
            .unwrap()
            .is_none());
        assert!(llm_cache_revision() > revision);
    }

    #[tokio::test]
    async fn connect_merges_by_normalized_url_preserves_fields_and_appends_models() {
        let pool = test_pool().await;
        let (base, captured) = spawn_models_server(
            200,
            r#"{"data":[{"id":"shared","display_name":"Remote Shared","context_length":111},{"id":"remote-only"}]}"#,
            Duration::ZERO,
        )
        .await;
        let provider = create_provider(
            &pool,
            ProviderCreate {
                name: "Existing".into(),
                api: Some("openai-completions".into()),
                base_url: format!("{base}/"),
                api_key: Some("sk-existing-secret".into()),
                headers: Some(json!({"X-Keep":"yes"})),
                compat: Some(json!({"keep":true})),
                is_enabled: Some(true),
                sort_order: None,
            },
            "admin",
        )
        .await
        .unwrap();
        let existing_model = create_model(
            &pool,
            &provider.id,
            ModelCreate {
                model_id: "shared".into(),
                name: Some("Custom Shared".into()),
                api: None,
                base_url: None,
                reasoning: Some(true),
                input: Some(vec!["text".into()]),
                input_limits: None,
                context_window: Some(9999),
                max_tokens: Some(2048),
                cost: None,
                cost_tiers: None,
                headers: None,
                compat: None,
                thinking_level_map: None,
                is_enabled: Some(true),
                sort_order: Some(5),
            },
            "admin",
        )
        .await
        .unwrap();
        record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();

        let response = connect_provider(
            &pool,
            ConnectRequest {
                intent: Some("custom".into()),
                name: Some("Other Name".into()),
                api: Some("openai-completions".into()),
                base_url: Some(base.clone()),
                baseline: Some("manual".into()),
                models: Some(vec![
                    ConnectModelInput {
                        model_id: Some("shared".into()),
                        name: Some("Request Shared".into()),
                        context_window: Some(1),
                        ..Default::default()
                    },
                    connect_model("added"),
                ]),
                discover: Some(true),
                ..Default::default()
            },
            "admin",
        )
        .await
        .unwrap();
        assert_eq!(response["status"], "merged");
        assert_eq!(response["providerId"], provider.id);
        assert_eq!(response["provider"]["name"], "Existing");
        assert_eq!(response["provider"]["api_key_set"], true);
        assert_eq!(response["provider"]["headers"]["X-Keep"], "yes");
        assert_eq!(response["provider"]["compat"]["keep"], true);
        assert_eq!(response["summary"]["baselineImported"], 1);
        assert_eq!(response["summary"]["discoveredCount"], 2);
        assert_eq!(response["summary"]["appendedFromDiscovery"], 1);
        assert_eq!(response["summary"]["totalCount"], 3);
        assert_eq!(response["summary"]["enabledCount"], 3);
        assert!(response["summary"]["discoveryWarning"].is_null());
        assert_eq!(count_rows(&pool, "llm_providers").await, 1);

        let shared: LlmModelRow = get_model_row(&pool, &existing_model.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(shared.name.as_deref(), Some("Custom Shared"));
        assert_eq!(shared.context_window, Some(9999));
        assert_eq!(shared.sort_order, 5);
        let remote_only: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM llm_models WHERE provider_id = ? AND model_id = 'remote-only'",
        )
        .bind(&provider.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(remote_only.0, 1);
        let added: (bool,) = sqlx::query_as(
            "SELECT is_enabled FROM llm_models WHERE provider_id = ? AND model_id = 'added'",
        )
        .bind(&provider.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(added.0);
        assert_eq!(
            captured.lock().unwrap()[0].as_deref(),
            Some("Bearer sk-existing-secret")
        );
        assert!(!response.to_string().contains("sk-existing-secret"));
        assert!(read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn connect_name_conflict_and_invalid_inputs_do_not_write() {
        let pool = test_pool().await;
        create_provider(
            &pool,
            ProviderCreate {
                name: "Taken".into(),
                api: Some("openai-completions".into()),
                base_url: "https://taken.example/v1".into(),
                api_key: None,
                headers: None,
                compat: None,
                is_enabled: Some(true),
                sort_order: None,
            },
            "admin",
        )
        .await
        .unwrap();

        let conflict = connect_provider(
            &pool,
            ConnectRequest {
                name: Some("taken".into()),
                base_url: Some("https://other.example/v1".into()),
                api: Some("openai-completions".into()),
                baseline: Some("manual".into()),
                models: Some(vec![connect_model("m1")]),
                ..Default::default()
            },
            "admin",
        )
        .await
        .unwrap_err();
        assert_eq!(conflict.0, StatusCode::CONFLICT);
        assert_eq!(conflict.1["error"], "name_conflict");
        assert_eq!(count_rows(&pool, "llm_providers").await, 1);
        assert_eq!(count_rows(&pool, "llm_models").await, 0);

        let invalid_requests = vec![
            ConnectRequest {
                base_url: Some("ftp://example.test".into()),
                ..base_connect_request("Bad URL", "openai-completions", "ftp://example.test")
            },
            base_connect_request("Bad URL 2", "openai-completions", "https://user:pass@example.test/v1"),
            base_connect_request("Bad URL 3", "openai-completions", "https://example.test/v1?x=1"),
            base_connect_request("Bad API", "gemini", "https://example.test/v1"),
            ConnectRequest {
                auth: Some(json!({"method":"magic"})),
                ..base_connect_request("Bad Auth", "openai-completions", "https://example.test/v1")
            },
            ConnectRequest {
                models: Some(vec![ConnectModelInput {
                    model_id: Some("".into()),
                    ..Default::default()
                }]),
                ..base_connect_request("Bad Model", "openai-completions", "https://example.test/v1")
            },
            ConnectRequest {
                models: Some(vec![ConnectModelInput {
                    model_id: Some("m1".into()),
                    input: Some(vec!["audio".into()]),
                    ..Default::default()
                }]),
                ..base_connect_request("Bad Input", "openai-completions", "https://example.test/v1")
            },
            ConnectRequest {
                baseline: Some("weird".into()),
                ..base_connect_request("Bad Baseline", "openai-completions", "https://example.test/v1")
            },
            ConnectRequest {
                auth: Some(json!({"method":"oauth"})),
                ..base_connect_request("No OAuth", "openai-completions", "https://example.test/v1")
            },
        ];
        for request in invalid_requests {
            let error = connect_provider(&pool, request, "admin")
                .await
                .unwrap_err();
            assert_eq!(error.0, StatusCode::BAD_REQUEST, "{}", error.1.0);
            assert!(
                matches!(
                    error.1["error"].as_str(),
                    Some("validation_error") | Some("auth_required")
                ),
                "{}",
                error.1.0
            );
            assert_eq!(count_rows(&pool, "llm_providers").await, 1);
            assert_eq!(count_rows(&pool, "llm_models").await, 0);
        }
    }

    #[tokio::test]
    async fn connect_updates_auth_per_d8_without_leaking_secrets() {
        let pool = test_pool().await;
        let provider = create_provider(
            &pool,
            provider_input("Auth Provider", Some("sk-old-key")),
            "admin",
        )
        .await
        .unwrap();
        create_model(&pool, &provider.id, model_input("existing-model", false), "admin")
            .await
            .unwrap();
        save_provider_oauth_credential(
            &pool,
            &provider.id,
            &json!({"access_token":"oauth-access-secret","refresh_token":"oauth-refresh-secret"}),
            Some(now_ms() + 60_000),
            Some("acct"),
        )
        .await
        .unwrap();
        record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();
        let before = get_provider_row(&pool, &provider.id).await.unwrap().unwrap();

        let response = connect_provider(
            &pool,
            ConnectRequest {
                intent: Some("custom".into()),
                name: Some("Auth Provider".into()),
                api: Some("openai-completions".into()),
                base_url: Some("https://example.test/v1".into()),
                auth: Some(json!({"method":"apiKey","apiKey":"sk-new-key-123"})),
                baseline: Some("none".into()),
                discover: Some(false),
                ..Default::default()
            },
            "admin",
        )
        .await
        .unwrap();
        assert_eq!(response["status"], "merged");
        assert_eq!(response["provider"]["auth_type"], "api_key");
        assert_eq!(response["provider"]["api_key_set"], true);
        assert_eq!(response["provider"]["oauth_connected"], false);
        assert_eq!(response["summary"]["authMethod"], "apiKey");
        let after = get_provider_row(&pool, &provider.id).await.unwrap().unwrap();
        assert_eq!(after.auth_type, AUTH_TYPE_API_KEY);
        assert_eq!(after.api_key.as_deref(), Some("sk-new-key-123"));
        assert!(after.auth_version > before.auth_version);
        let oauth_rows = count_rows(&pool, "llm_provider_oauth").await;
        assert_eq!(oauth_rows, 0);
        let body = response.to_string();
        assert!(!body.contains("sk-new-key-123"));
        assert!(!body.contains("oauth-access-secret"));
        assert!(!body.contains("oauth-refresh-secret"));
        assert!(read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());

        for auth in [None, Some(json!({"method":"none"}))] {
            let preserved = connect_provider(
                &pool,
                ConnectRequest {
                    name: Some("Auth Provider".into()),
                    api: Some("openai-completions".into()),
                    base_url: Some("https://example.test/v1".into()),
                    auth,
                    baseline: Some("none".into()),
                    discover: Some(false),
                    ..Default::default()
                },
                "admin",
            )
            .await
            .unwrap();
            assert_eq!(preserved["provider"]["auth_type"], "api_key");
            assert_eq!(preserved["provider"]["api_key_set"], true);
        }

        save_provider_oauth_credential(
            &pool,
            &provider.id,
            &json!({"access_token":"oauth-access-2","refresh_token":"oauth-refresh-2"}),
            Some(now_ms() + 60_000),
            Some("acct"),
        )
        .await
        .unwrap();
        let oauth_connect = connect_provider(
            &pool,
            ConnectRequest {
                name: Some("Auth Provider".into()),
                api: Some("openai-completions".into()),
                base_url: Some("https://example.test/v1".into()),
                auth: Some(json!({"method":"oauth"})),
                baseline: Some("none".into()),
                discover: Some(false),
                ..Default::default()
            },
            "admin",
        )
        .await
        .unwrap();
        assert_eq!(oauth_connect["provider"]["auth_type"], "oauth");
        assert_eq!(oauth_connect["provider"]["oauth_connected"], true);
        assert_eq!(oauth_connect["provider"]["api_key_set"], false);
        assert_eq!(count_rows(&pool, "llm_provider_oauth").await, 1);
        let oauth_body = oauth_connect.to_string();
        assert!(!oauth_body.contains("oauth-access-2"));
        assert!(!oauth_body.contains("oauth-refresh-2"));
    }

    #[tokio::test]
    async fn connect_default_selection_prefers_catalog_order_and_keeps_existing_default() {
        let pool = test_pool().await;
        let preset = provider_presets()
            .into_iter()
            .find(|provider| provider.id == "together")
            .unwrap();
        let first_catalog = preset.models[0].model_id.clone();
        let min_catalog = preset
            .models
            .iter()
            .map(|model| model.model_id.clone())
            .min()
            .unwrap();
        assert_ne!(first_catalog, min_catalog);
        let created = connect_provider(
            &pool,
            ConnectRequest {
                intent: Some("recommended".into()),
                provider_id: Some("together".into()),
                name: Some("Together".into()),
                api: Some(preset.api.clone()),
                base_url: Some(preset.base_url.clone()),
                baseline: Some("catalog".into()),
                auth: Some(json!({"method":"none"})),
                discover: Some(false),
                ..Default::default()
            },
            "admin",
        )
        .await
        .unwrap();
        let provider_id = created["providerId"].as_str().unwrap().to_string();
        assert_eq!(created["summary"]["defaultModel"]["modelId"], first_catalog);
        assert_eq!(created["summary"]["defaultModel"]["autoSet"], true);
        assert_eq!(created["summary"]["defaultModel"]["provider"], provider_id);
        let defaults: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_models WHERE is_default = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(defaults, 1);
    }

    #[tokio::test]
    async fn connect_default_fallback_is_deterministic_and_does_not_replace_default() {
        let pool = test_pool().await;
        let first = connect_provider(
            &pool,
            ConnectRequest {
                intent: Some("custom".into()),
                name: Some("Custom One".into()),
                api: Some("openai-completions".into()),
                base_url: Some("https://custom-one.example/v1".into()),
                baseline: Some("manual".into()),
                compat: Some(json!({"forceAdaptiveThinking": true})),
                models: Some(vec![connect_model("b-model"), connect_model("a-model")]),
                discover: Some(false),
                ..Default::default()
            },
            "admin",
        )
        .await
        .unwrap();
        let first_provider_id = first["providerId"].as_str().unwrap().to_string();
        assert_eq!(first["provider"]["compat"]["forceAdaptiveThinking"], true);
        assert_eq!(first["summary"]["defaultModel"]["modelId"], "a-model");
        assert_eq!(first["summary"]["defaultModel"]["autoSet"], true);

        let second = connect_provider(
            &pool,
            ConnectRequest {
                intent: Some("custom".into()),
                name: Some("Custom Two".into()),
                api: Some("openai-completions".into()),
                base_url: Some("https://custom-two.example/v1".into()),
                baseline: Some("manual".into()),
                models: Some(vec![connect_model("z-model")]),
                discover: Some(false),
                ..Default::default()
            },
            "admin",
        )
        .await
        .unwrap();
        assert_eq!(second["summary"]["defaultModel"]["modelId"], "a-model");
        assert_eq!(
            second["summary"]["defaultModel"]["provider"],
            first_provider_id
        );
        assert_eq!(second["summary"]["defaultModel"]["autoSet"], false);
        let defaults: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_models WHERE is_default = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(defaults, 1);

        // Existing provider with all models disabled gets one deterministic enabled model.
        let disabled_provider = create_provider(
            &pool,
            ProviderCreate {
                name: "Disabled Pool".into(),
                api: Some("openai-completions".into()),
                base_url: "https://disabled.example/v1".into(),
                api_key: None,
                headers: None,
                compat: None,
                is_enabled: Some(true),
                sort_order: None,
            },
            "admin",
        )
        .await
        .unwrap();
        create_model(
            &pool,
            &disabled_provider.id,
            ModelCreate {
                model_id: "only-disabled".into(),
                name: Some("Only Disabled".into()),
                api: None,
                base_url: None,
                reasoning: Some(false),
                input: None,
                input_limits: None,
                context_window: None,
                max_tokens: None,
                cost: None,
                cost_tiers: None,
                headers: None,
                compat: None,
                thinking_level_map: None,
                is_enabled: Some(false),
                sort_order: None,
            },
            "admin",
        )
        .await
        .unwrap();
        let merged = connect_provider(
            &pool,
            ConnectRequest {
                intent: Some("custom".into()),
                name: Some("Disabled Pool".into()),
                api: Some("openai-completions".into()),
                base_url: Some("https://disabled.example/v1".into()),
                baseline: Some("none".into()),
                discover: Some(false),
                ..Default::default()
            },
            "admin",
        )
        .await
        .unwrap();
        assert_eq!(merged["summary"]["enabledScopeAdjusted"], true);
        assert_eq!(merged["summary"]["enabledCount"], 1);
        assert_eq!(merged["summary"]["defaultModel"]["modelId"], "a-model");
        assert_eq!(merged["summary"]["defaultModel"]["autoSet"], false);
    }

    #[tokio::test]
    async fn connect_discovery_failure_keeps_baseline_and_returns_warning() {
        let pool = test_pool().await;
        let (base, _) = spawn_models_server(500, r#"{"error":"boom"}"#, Duration::ZERO).await;
        let key = "sk-failure-secret-key";
        let response = connect_provider(
            &pool,
            ConnectRequest {
                intent: Some("custom".into()),
                name: Some("Failing Discovery".into()),
                api: Some("openai-completions".into()),
                base_url: Some(base.clone()),
                auth: Some(json!({"method":"apiKey","apiKey":key})),
                baseline: Some("manual".into()),
                models: Some(vec![connect_model("baseline-model")]),
                discover: Some(true),
                ..Default::default()
            },
            "admin",
        )
        .await
        .unwrap();
        assert_eq!(response["status"], "created");
        assert_eq!(response["summary"]["baselineImported"], 1);
        assert_eq!(response["summary"]["discoveredCount"], 0);
        assert_eq!(response["summary"]["appendedFromDiscovery"], 0);
        assert_eq!(response["summary"]["totalCount"], 1);
        assert_eq!(response["summary"]["enabledCount"], 1);
        assert!(response["summary"]["discoveryWarning"]
            .as_str()
            .unwrap()
            .contains("HTTP 500"));
        assert_eq!(response["provider"]["models"][0]["model_id"], "baseline-model");
        assert_eq!(response["provider"]["api_key_set"], true);
        assert!(!response.to_string().contains(key));

        let (slow_base, _) =
            spawn_models_server(200, r#"{"data":[{"id":"slow-model"}]}"#, Duration::from_millis(400))
                .await;
        let timed_out = connect_provider_with_timeout(
            &pool,
            ConnectRequest {
                intent: Some("custom".into()),
                name: Some("Slow Discovery".into()),
                api: Some("openai-completions".into()),
                base_url: Some(slow_base),
                auth: Some(json!({"method":"apiKey","apiKey":key})),
                baseline: Some("manual".into()),
                models: Some(vec![connect_model("baseline-model")]),
                discover: Some(true),
                ..Default::default()
            },
            "admin",
            Duration::from_millis(80),
        )
        .await
        .unwrap();
        assert_eq!(timed_out["status"], "created");
        assert_eq!(timed_out["summary"]["totalCount"], 1);
        assert!(timed_out["summary"]["discoveryWarning"]
            .as_str()
            .unwrap()
            .contains("timed out"));
        assert!(!timed_out.to_string().contains(key));
    }

    #[tokio::test]
    async fn new_routes_require_admin_and_reject_anonymous_and_regular_users() {
        let pool = test_pool().await;
        let app = axum::Router::new().nest(
            "/api/llm",
            router().with_state(LlmState::with_new_oauth(pool.clone())),
        );
        let admin = crate::auth::test_access_token("admin-user", "admin");
        let user = crate::auth::test_access_token("regular-user", "user");
        let cases = [
            (
                "/api/llm/providers/discover",
                json!({"baseUrl":"ftp://invalid","api":"openai-completions"}),
            ),
            (
                "/api/llm/providers/connect",
                json!({"name":"Bad","baseUrl":"ftp://invalid","api":"openai-completions"}),
            ),
        ];
        for (uri, body) in cases {
            let (status, _) =
                call_llm_app(&app, "POST", uri, None, Some(body.clone())).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
            let (status, _) =
                call_llm_app(&app, "POST", uri, Some(&user), Some(body.clone())).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
            let (status, error_body) =
                call_llm_app(&app, "POST", uri, Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {error_body}");
            assert_eq!(error_body["error"], "validation_error");
        }
        assert_eq!(count_rows(&pool, "llm_providers").await, 0);
        assert_eq!(count_rows(&pool, "llm_models").await, 0);
    }

    #[tokio::test]
    async fn existing_writes_invalidate_refresh_and_cache_revision() {
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("Writes", Some("sk-writes")), "admin")
            .await
            .unwrap();
        record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();
        let revision = llm_cache_revision();
        let mut patch = provider_patch();
        patch.name = Some("Writes Renamed".into());
        update_provider(&pool, &provider.id, patch, "admin")
            .await
            .unwrap();
        assert!(read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
        assert!(llm_cache_revision() > revision);

        record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();
        let revision = llm_cache_revision();
        let model = create_model(&pool, &provider.id, model_input("m1", false), "admin")
            .await
            .unwrap();
        assert!(read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
        assert!(llm_cache_revision() > revision);

        record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();
        let revision = llm_cache_revision();
        update_model(
            &pool,
            &model.id,
            ModelUpdate {
                model_id: None,
                name: Some("Renamed".into()),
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
                is_enabled: None,
                sort_order: None,
            },
            "admin",
        )
        .await
        .unwrap();
        assert!(read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
        assert!(llm_cache_revision() > revision);

        record_provider_refresh_success(&pool, &provider.id, now_ms())
            .await
            .unwrap();
        set_default_model(&pool, &model.id).await.unwrap();
        assert!(read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .is_none());
    }


    #[test]
    fn resolved_model_to_quickpi_config_propagates_oauth_fields() {
        let mut auth = AuthResolution {
            auth_type: "oauth".into(),
            access_token: Some("quickpi-oauth-secret".into()),
            oauth: true,
            headers: BTreeMap::from([
                (
                    "Authorization".into(),
                    "Bearer quickpi-oauth-secret".into(),
                ),
                ("X-OAuth-Test".into(), "yes".into()),
            ]),
            base_url: Some("https://override.example/v1".into()),
            params: BTreeMap::from([("provider_param".into(), "value".into())]),
            auth_version: 4,
            oauth_token_hash: Some("token-hash".into()),
            adapter_id: Some("github-copilot".into()),
            ..AuthResolution::default()
        };
        auth.headers.insert(
            "Authorization".into(),
            "Bearer quickpi-oauth-secret".into(),
        );
        let mut model = ResolvedModel {
            provider_id: "row-provider-id".into(),
            provider_name: "Copilot".into(),
            model_row_id: "row-model-id".into(),
            model_id: "gpt-copilot".into(),
            name: "Copilot GPT".into(),
            api: "openai-responses".into(),
            base_url: "https://override.example/v1".into(),
            api_key: None,
            auth_type: "oauth".into(),
            auth_version: 4,
            oauth_token_hash: Some("token-hash".into()),
            auth: auth.clone(),
            headers: BTreeMap::from([
                (
                    "Authorization".into(),
                    "Bearer quickpi-oauth-secret".into(),
                ),
                ("X-OAuth-Test".into(), "yes".into()),
            ]),
            compat: None,
            thinking_level_map: None,
            reasoning: false,
            input: vec!["text".into()],
            context_window: 32768,
            max_tokens: 8192,
            fingerprint: String::new(),
        };
        model.fingerprint = fingerprint(&model);
        assert!(!model.fingerprint.contains("quickpi-oauth-secret"));
        assert!(!model.fingerprint.contains("token-hash"));

        let config = model.to_quickpi_config();
        assert_eq!(config.base_url, "https://override.example/v1");
        assert_eq!(config.api_key, None);
        assert_eq!(
            config.headers.get("Authorization").map(String::as_str),
            Some("Bearer quickpi-oauth-secret")
        );
        assert_eq!(config.headers.get("X-OAuth-Test").map(String::as_str), Some("yes"));
        assert!(config.is_oauth);
        assert_eq!(config.auth_provider.as_deref(), Some("github-copilot"));
        assert_eq!(
            config.auth_params.get("provider_param").map(String::as_str),
            Some("value")
        );

        // The fingerprint changes when only the token hash changes.
        let baseline = model.fingerprint.clone();
        model.oauth_token_hash = Some("other-token-hash".into());
        model.auth.oauth_token_hash = Some("other-token-hash".into());
        model.fingerprint = fingerprint(&model);
        assert_ne!(baseline, model.fingerprint);
    }

    #[tokio::test]
    async fn resolve_model_choice_and_session_refuse_disabled_model_and_provider() {
        let pool = test_pool().await;
        let provider = create_provider(&pool, provider_input("Disabled Test", Some("sk-test")), "admin")
            .await
            .unwrap();
        let model = create_model(&pool, &provider.id, model_input("gpt-disabled", false), "admin")
            .await
            .unwrap();

        sqlx::query("UPDATE llm_models SET is_enabled = 0 WHERE id = ?")
            .bind(&model.id)
            .execute(&pool)
            .await
            .unwrap();
        let error = resolve_model_choice(&pool, Some(&model.id)).await.unwrap_err();
        assert!(error.to_string().contains("disabled"), "{error}");
        let error = resolve_session_model(&pool, Some(&provider.id), Some(&model.model_id))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("disabled"), "{error}");

        sqlx::query("UPDATE llm_models SET is_enabled = 1 WHERE id = ?")
            .bind(&model.id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE llm_providers SET is_enabled = 0 WHERE id = ?")
            .bind(&provider.id)
            .execute(&pool)
            .await
            .unwrap();
        let error = resolve_model_choice(&pool, Some(&model.id)).await.unwrap_err();
        assert!(error.to_string().contains("disabled"), "{error}");
        let error = resolve_session_model(&pool, Some(&provider.id), Some(&model.model_id))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("disabled"), "{error}");
    }

    #[tokio::test]
    async fn oauth_refresh_updates_resolved_model_config_and_fingerprint() {
        struct RefreshAdapter;

        #[async_trait::async_trait]
        impl crate::llm_oauth::ProviderOAuthAdapter for RefreshAdapter {
            fn provider_id(&self) -> &'static str {
                "anthropic"
            }
            fn api(&self) -> &'static str {
                "anthropic-messages"
            }
            async fn start(&self) -> Result<crate::llm_oauth::OAuthStep, crate::llm_oauth::OAuthError> {
                Err(crate::llm_oauth::OAuthError::new("unused"))
            }
            async fn refresh(
                &self,
                _credential: &Value,
            ) -> Result<crate::llm_oauth::OAuthTokens, crate::llm_oauth::OAuthError> {
                Ok(crate::llm_oauth::OAuthTokens {
                    access_token: "refreshed-config-access".into(),
                    refresh_token: Some("refreshed-config-refresh".into()),
                    expires_in_seconds: Some(3600),
                    expires_at_ms: None,
                    account_label: None,
                    extra: serde_json::Map::new(),
                })
            }
            fn apply_auth(
                &self,
                credential: &Value,
                _base_url: &str,
            ) -> crate::llm_oauth::OAuthAppliedAuth {
                let token = oauth_access_token(credential).unwrap_or_default();
                let mut headers = BTreeMap::new();
                headers.insert("Authorization".into(), format!("Bearer {token}"));
                crate::llm_oauth::OAuthAppliedAuth {
                    headers,
                    base_url: None,
                    params: BTreeMap::new(),
                }
            }
        }

        let pool = test_pool().await;
        let provider = create_provider(
            &pool,
            ProviderCreate {
                name: "Anthropic Refresh".into(),
                api: Some("anthropic-messages".into()),
                base_url: "https://api.anthropic.com".into(),
                api_key: None,
                headers: None,
                compat: None,
                is_enabled: Some(true),
                sort_order: None,
            },
            "admin",
        )
        .await
        .unwrap();
        let model = create_model(&pool, &provider.id, model_input("claude-refresh", false), "admin")
            .await
            .unwrap();
        save_provider_oauth_credential(
            &pool,
            &provider.id,
            &json!({
                "type": "oauth",
                "provider": "anthropic",
                "access_token": "config-old-access",
                "refresh_token": "config-old-refresh",
            }),
            Some(now_ms() + 10 * 60 * 1000),
            Some("acct"),
        )
        .await
        .unwrap();
        let oauth = Arc::new(crate::llm_oauth::OAuthFlowState::with_adapters(
            pool.clone(),
            Arc::new(crate::stream::StreamHub::new()),
            vec![Arc::new(RefreshAdapter) as Arc<dyn crate::llm_oauth::ProviderOAuthAdapter>],
        ));
        let provider_row = get_provider_row(&pool, &provider.id).await.unwrap().unwrap();
        let model_row = get_model_row(&pool, &model.id).await.unwrap().unwrap();
        let before = resolved_from_rows_with_oauth(
            &pool,
            provider_row.clone(),
            model_row.clone(),
            Some(&oauth),
        )
        .await
        .unwrap();
        let before_config = before.to_quickpi_config();
        assert_eq!(
            before_config.headers.get("Authorization").map(String::as_str),
            Some("Bearer config-old-access")
        );

        sqlx::query("UPDATE llm_provider_oauth SET expires_at = ? WHERE provider_id = ?")
            .bind(now_ms() + 60_000)
            .bind(&provider.id)
            .execute(&pool)
            .await
            .unwrap();
        let after = resolved_from_rows_with_oauth(
            &pool,
            provider_row,
            model_row,
            Some(&oauth),
        )
        .await
        .unwrap();
        let after_config = after.to_quickpi_config();
        assert!(after_config.is_oauth);
        assert_eq!(
            after_config.headers.get("Authorization").map(String::as_str),
            Some("Bearer refreshed-config-access")
        );
        assert!(!after_config
            .headers
            .values()
            .any(|value| value.contains("config-old-access")));
        assert_eq!(after_config.api_key, None);
        assert_ne!(before.fingerprint, after.fingerprint);
        assert!(!after.fingerprint.contains("refreshed-config-access"));
        assert!(!after.fingerprint.contains("config-old-access"));
        assert!(after.auth_version > before.auth_version);
    }
}
