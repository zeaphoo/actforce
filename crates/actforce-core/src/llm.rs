//! Online LLM provider/model registry.
//!
//! This module owns the admin-side CRUD, the user-facing model catalog, and the
//! runtime resolver. LangPower / local inference is intentionally out of scope.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, patch, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::auth::{decode_jwt, extract_token_from_headers, JwtClaims};
use crate::config::CONFIG;
use crate::database::{gen_prefix_random_id, DbPool};

pub const SUPPORTED_APIS: &[&str] = &[
    "openai-completions",
    "openai-responses",
    "anthropic-messages",
];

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

fn validate_base_url(base_url: &str) -> ApiResult<()> {
    let value = base_url.trim();
    if value.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "base_url is required"));
    }
    let lower = value.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "base_url must start with http:// or https://",
        ));
    }
    Ok(())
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
    let mut value = base_url.trim().trim_end_matches('/').to_string();
    // Anthropic's provider appends `/v1/messages`; callers usually paste a
    // base URL with `/v1` from other APIs, so strip it here.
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
            tiers: row.cost_tiers_json.as_deref().and_then(parse_optional_json),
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

fn provider_view(row: LlmProviderRow, models: Vec<ModelView>) -> ProviderView {
    ProviderView {
        id: row.id,
        name: row.name,
        api: row.api,
        base_url: row.base_url,
        api_key_set: row.api_key.is_some(),
        api_key_hint: api_key_hint(row.api_key.as_deref()),
        headers: parse_json_object(&row.headers_json),
        compat: parse_json_object(&row.compat_json),
        is_enabled: row.is_enabled,
        sort_order: row.sort_order,
        models,
    }
}

pub async fn list_providers(pool: &DbPool, include_disabled: bool) -> anyhow::Result<Vec<ProviderView>> {
    let providers: Vec<LlmProviderRow> = if include_disabled {
        sqlx::query_as(
            "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order \
             FROM llm_providers ORDER BY sort_order, name COLLATE NOCASE",
        )
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order \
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
             thinking_level_map_json, is_enabled, is_default, sort_order \
             FROM llm_models ORDER BY sort_order, model_id",
        )
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
             input_limits_json, context_window, max_tokens, cost_input, cost_output, \
             cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
             thinking_level_map_json, is_enabled, is_default, sort_order \
             FROM llm_models WHERE is_enabled = 1 ORDER BY sort_order, model_id",
        )
        .fetch_all(pool)
        .await?
    };

    let mut grouped: BTreeMap<String, Vec<ModelView>> = BTreeMap::new();
    for model in &models {
        grouped
            .entry(model.provider_id.clone())
            .or_default()
            .push(ModelView::from(model));
    }

    Ok(providers
        .into_iter()
        .map(|provider| {
            let models = grouped.remove(&provider.id).unwrap_or_default();
            provider_view(provider, models)
        })
        .collect())
}

async fn get_provider_row(pool: &DbPool, id: &str) -> anyhow::Result<Option<LlmProviderRow>> {
    Ok(sqlx::query_as(
        "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order \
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
         thinking_level_map_json, is_enabled, is_default, sort_order \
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
         thinking_level_map_json, is_enabled, is_default, sort_order \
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

#[derive(Debug, Deserialize)]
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
    if let Some(base_url) = input.base_url.as_deref() {
        validate_base_url(base_url)?;
    }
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
        input.base_url.clone(),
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
    validate_base_url(&input.base_url)?;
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

    let result = sqlx::query(
        "INSERT INTO llm_providers \
         (id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, created_by, updated_by) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(&api)
    .bind(input.base_url.trim())
    .bind(input.api_key.filter(|v| !v.is_empty()))
    .bind(headers)
    .bind(compat)
    .bind(input.is_enabled.unwrap_or(true))
    .bind(input.sort_order.unwrap_or(0))
    .bind(user_id)
    .bind(user_id)
    .execute(pool)
    .await;

    match result {
        Ok(_) => {
            let row = get_provider_row(pool, &id)
                .await
                .map_err(internal_error)?
                .ok_or_else(|| api_error(StatusCode::INTERNAL_SERVER_ERROR, PROVIDER_NOT_FOUND))?;
            Ok(provider_view(row, Vec::new()))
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
    let base_url = input.base_url.unwrap_or(current.base_url);
    validate_base_url(&base_url)?;
    let api_key = match input.api_key {
        Some(value) if value.is_empty() => None,
        Some(value) => Some(value),
        None => current.api_key,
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
    let result = sqlx::query(
        "UPDATE llm_providers SET name = ?, api = ?, base_url = ?, api_key = ?, headers_json = ?, \
         compat_json = ?, is_enabled = ?, sort_order = ?, updated_by = ?, updated_at = CURRENT_TIMESTAMP \
         WHERE id = ?",
    )
    .bind(&name)
    .bind(&api)
    .bind(base_url.trim())
    .bind(&api_key)
    .bind(&headers)
    .bind(&compat)
    .bind(is_enabled)
    .bind(sort_order)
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
    if !is_enabled {
        sqlx::query("UPDATE llm_models SET is_default = 0 WHERE provider_id = ? AND is_default = 1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(internal_error)?;
    }
    tx.commit().await.map_err(internal_error)?;

    let row = get_provider_row(pool, id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, PROVIDER_NOT_FOUND))?;
    let models = provider_models(pool, id).await.map_err(internal_error)?;
    Ok(provider_view(row, models))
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
    if let Some(base_url) = input.base_url.as_deref() {
        validate_base_url(base_url)?;
    }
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
         headers_json = ?, compat_json = ?, thinking_level_map_json = ?, is_enabled = ?, \
         is_default = ?, sort_order = ?, updated_by = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
    )
    .bind(model_id.trim())
    .bind(input.name.or(current.name))
    .bind(input.api.or(current.api))
    .bind(input.base_url.or(current.base_url))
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

    let row = get_model_row(pool, id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, MODEL_NOT_FOUND))?;
    Ok(ModelView::from(&row))
}

pub async fn delete_model(pool: &DbPool, id: &str) -> ApiResult<()> {
    let result = sqlx::query("DELETE FROM llm_models WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await
        .map_err(internal_error)?;
    if result.rows_affected() == 0 {
        return Err(api_error(StatusCode::NOT_FOUND, MODEL_NOT_FOUND));
    }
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

    let row = get_model_row(pool, id)
        .await
        .map_err(internal_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, MODEL_NOT_FOUND))?;
    Ok(ModelView::from(&row))
}

pub async fn catalog(pool: &DbPool) -> anyhow::Result<CatalogResponse> {
    let providers: Vec<LlmProviderRow> = sqlx::query_as(
        "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order \
         FROM llm_providers WHERE is_enabled = 1 ORDER BY sort_order, name COLLATE NOCASE",
    )
    .fetch_all(pool)
    .await?;
    let models: Vec<LlmModelRow> = sqlx::query_as(
        "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
         input_limits_json, context_window, max_tokens, cost_input, cost_output, \
         cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
         thinking_level_map_json, is_enabled, is_default, sort_order \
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

#[derive(Debug, Clone)]
pub struct ResolvedModel {
    pub provider_id: String,
    pub provider_name: String,
    pub model_row_id: String,
    pub model_id: String,
    pub name: String,
    pub api: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub compat: Option<Value>,
    pub thinking_level_map: Option<Value>,
    pub reasoning: bool,
    pub input: Vec<String>,
    pub context_window: u64,
    pub max_tokens: u64,
    pub fingerprint: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedSelection {
    pub model: ResolvedModel,
    pub fallback: bool,
}

impl ResolvedModel {
    pub fn to_quickpi_config(&self) -> quickpi::ModelConfig {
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

fn resolved_from_rows(provider: LlmProviderRow, model: LlmModelRow) -> anyhow::Result<ResolvedModel> {
    let api = model.api.clone().unwrap_or_else(|| provider.api.clone());
    let base_url = model
        .base_url
        .clone()
        .unwrap_or_else(|| provider.base_url.clone());
    let base_url = normalize_base_url(&api, &base_url);
    let headers_value = merge_json_objects(
        &provider.headers_json,
        model.headers_json.as_deref(),
    );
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
        api_key: provider.api_key,
        headers: headers_from_json(&headers_value),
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
    let mut resolved = ResolvedModel {
        provider_id: "env".to_string(),
        provider_name: "Environment".to_string(),
        model_row_id: "env".to_string(),
        model_id: model_id.clone(),
        name: model_id,
        api: "openai-completions".to_string(),
        base_url: normalize_base_url("openai-completions", &base_url),
        api_key: std::env::var("LLM_API_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty()),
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
         m.sort_order \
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
    if let Some((provider, model)) = enabled_model_join(pool, requested).await? {
        let row = resolved_from_rows(provider, model)?;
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
            let row = resolved_from_rows(p, m)?;
            return Ok(ResolvedSelection { model: row, fallback: false });
        }
        // Otherwise treat it as an ActForce llm_models row id.
        if let Ok(selection) = resolve_model_choice(pool, Some(model_id)).await {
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
             thinking_level_map_json, is_enabled, is_default, sort_order \
             FROM llm_models WHERE model_id = ? AND provider_id = ? AND is_enabled = 1 LIMIT 1",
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
             thinking_level_map_json, is_enabled, is_default, sort_order \
             FROM llm_models WHERE model_id = ? AND is_enabled = 1 LIMIT 1",
        )
        .bind(model_id)
        .fetch_optional(pool)
        .await?
    };
    let Some(model) = row else { return Ok(None) };
    let Some(provider_row) = get_provider_row(pool, &model.provider_id).await? else {
        return Ok(None);
    };
    if !provider_row.is_enabled {
        return Ok(None);
    }
    Ok(Some((provider_row, model)))
}

pub use crate::model_catalog::CatalogProvider as ProviderPreset;

/// Offline provider presets backed by the bundled model catalog.
///
/// No network or third-party directory is contacted; the admin can edit every
/// field after selecting one.
pub fn provider_presets() -> Vec<ProviderPreset> {
    crate::model_catalog::providers().to_vec()
}

#[derive(Clone)]
pub struct LlmState {
    pub db_pool: DbPool,
}

pub fn router() -> Router<LlmState> {
    Router::new()
        .route("/provider-presets", get(provider_presets_handler))
        .route("/model-catalog/search", get(model_catalog_search_handler))
        .route("/providers", get(list_providers_handler).post(create_provider_handler))
        .route(
            "/providers/{id}",
            patch(update_provider_handler).delete(delete_provider_handler),
        )
        .route("/providers/{id}/models", get(list_provider_models_handler).post(create_model_handler))
        .route("/providers/{id}/models/import", post(import_models_handler))
        .route("/providers/{id}/test", post(test_provider_handler))
        .route("/providers/{id}/discover", post(discover_models_handler))
        .route("/models/batch", post(batch_models_handler))
        .route("/models/{id}", patch(update_model_handler).delete(delete_model_handler))
        .route("/models/{id}/test", post(test_model_handler))
        .route("/models/{id}/default", post(set_default_handler))
        .route("/catalog", get(catalog_handler))
}

async fn provider_presets_handler(headers: HeaderMap) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    Ok(Json(json!({ "presets": provider_presets() })))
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
    Ok(Json(json!({ "added": added })))
}

fn test_headers(provider: &LlmProviderRow, include_version: bool) -> reqwest::header::HeaderMap {
    use reqwest::header::{HeaderMap as ReqHeaderMap, HeaderName, HeaderValue};
    let mut headers = ReqHeaderMap::new();
    if let Some(key) = provider.api_key.as_deref() {
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {key}")) {
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
        if let Ok(value) = HeaderValue::from_str(key) {
            headers.insert(HeaderName::from_static("x-api-key"), value);
        }
    }
    for (name, value) in headers_from_json(&parse_json_object(&provider.headers_json)) {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            headers.insert(name, value);
        }
    }
    if include_version {
        headers.insert(
            HeaderName::from_static("anthropic-version"),
            HeaderValue::from_static("2023-06-01"),
        );
    }
    headers
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

async fn fetch_models(provider: &LlmProviderRow) -> Result<(reqwest::StatusCode, String), String> {
    let url = models_endpoint(&provider.api, &provider.base_url);
    let response = http_client()
        .get(&url)
        .headers(test_headers(provider, provider.api == "anthropic-messages"))
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status();
    if let Some(length) = response.content_length() {
        if length > 2 * 1024 * 1024 {
            return Err("model listing is too large".to_string());
        }
    }
    let text = response.text().await.map_err(|error| error.to_string())?;
    if text.len() > 2 * 1024 * 1024 {
        return Err("model listing is too large".to_string());
    }
    Ok((status, text))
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
    match fetch_models(&provider).await {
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
        Err(error) => Ok(Json(json!({
            "ok": false,
            "latency_ms": started.elapsed().as_millis(),
            "error": error,
        }))),
    }
}

#[derive(Debug, Clone, Serialize)]
struct DiscoveredModel {
    model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_window: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_level_map: Option<Value>,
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
const DISCOVERY_MAX_TOKENS_FIELDS: &[&str] = &[
    "max_output_tokens",
    "maxOutputTokens",
    "max_completion_tokens",
    "outputTokenLimit",
];
const DISCOVERY_REASONING_FIELDS: &[&str] = &[
    "supports_reasoning",
    "supportsReasoning",
    "reasoning",
    "thinking",
];
const DISCOVERY_EFFORT_LEVELS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];

fn clean_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn first_positive_integer(item: &Value, fields: &[&str]) -> Option<i64> {
    for field in fields {
        let Some(raw) = item.get(*field) else { continue };
        let number = if let Some(value) = raw.as_i64() {
            Some(value)
        } else {
            raw.as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty() && value.chars().all(|ch| ch.is_ascii_digit()))
                .and_then(|value| value.parse::<i64>().ok())
        };
        if let Some(value) = number.filter(|value| *value > 0) {
            return Some(value);
        }
    }
    None
}

fn discovery_input(item: &Value) -> Option<Vec<String>> {
    let modalities_input = item
        .get("modalities")
        .and_then(Value::as_object)
        .and_then(|modalities| modalities.get("input"));
    let architecture_input = item
        .get("architecture")
        .and_then(Value::as_object)
        .and_then(|architecture| architecture.get("input_modalities"));
    let candidates = [
        modalities_input,
        item.get("input_modalities"),
        architecture_input,
        item.get("input"),
    ];
    let list = candidates.into_iter().flatten().find_map(Value::as_array)?;
    let mut out: Vec<String> = Vec::new();
    for entry in list {
        let Some(value) = entry.as_str() else { continue };
        let value = value.trim().to_ascii_lowercase();
        if (value == "text" || value == "image") && !out.contains(&value) {
            out.push(value);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn discovery_thinking_level_map(item: &Value) -> Option<Value> {
    let nested_effort = item
        .get("effort")
        .and_then(Value::as_object)
        .and_then(|effort| {
            effort
                .get("supported_levels")
                .or_else(|| effort.get("supportedLevels"))
        });
    let list = item
        .get("supported_efforts")
        .or_else(|| item.get("supportedEfforts"))
        .or_else(|| item.get("reasoning_levels"))
        .or(nested_effort)
        .and_then(Value::as_array)?;
    let advertised: std::collections::HashSet<&str> = list
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if !DISCOVERY_EFFORT_LEVELS
        .iter()
        .any(|level| advertised.contains(level))
    {
        return None;
    }
    let mut map = Map::new();
    for level in DISCOVERY_EFFORT_LEVELS {
        if !advertised.contains(level) {
            map.insert((*level).to_string(), Value::Null);
        } else if *level == "xhigh" || *level == "max" {
            map.insert((*level).to_string(), Value::String((*level).to_string()));
        }
    }
    Some(Value::Object(map))
}

fn discovery_capabilities(item: &Value) -> (Option<bool>, Option<Vec<String>>, Option<i64>, Option<i64>, Option<Value>) {
    let reasoning = DISCOVERY_REASONING_FIELDS
        .iter()
        .any(|field| item.get(*field).and_then(Value::as_bool) == Some(true));
    let reasoning = reasoning.then_some(true);
    let thinking_level_map = if reasoning.is_some() {
        discovery_thinking_level_map(item)
    } else {
        None
    };
    (
        reasoning,
        discovery_input(item),
        first_positive_integer(item, DISCOVERY_CONTEXT_FIELDS),
        first_positive_integer(item, DISCOVERY_MAX_TOKENS_FIELDS),
        thinking_level_map,
    )
}

fn discovery_model_from_value(value: &Value) -> Option<DiscoveredModel> {
    if let Some(id) = value.as_str() {
        let id = id.trim();
        return (!id.is_empty()).then(|| DiscoveredModel {
            model_id: id.to_string(),
            name: None,
            reasoning: None,
            input: None,
            context_window: None,
            max_tokens: None,
            thinking_level_map: None,
        });
    }
    let item = value.as_object()?;
    let raw_id = clean_str(item.get("id"))
        .or_else(|| clean_str(item.get("model")))
        .or_else(|| clean_str(item.get("name")))?;
    let model_id = raw_id.strip_prefix("models/").unwrap_or(&raw_id).to_string();
    if model_id.is_empty() {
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
    let (reasoning, input, context_window, max_tokens, thinking_level_map) =
        discovery_capabilities(value);
    Some(DiscoveredModel {
        model_id,
        name,
        reasoning,
        input,
        context_window,
        max_tokens,
        thinking_level_map,
    })
}

fn parse_discovered_models(body: &str) -> Vec<DiscoveredModel> {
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
        if out.len() >= 1000 {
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
    let (status, body) = fetch_models(&provider)
        .await
        .map_err(|error| api_error(StatusCode::BAD_GATEWAY, error))?;
    if !status.is_success() {
        return Err(api_error(
            StatusCode::BAD_GATEWAY,
            format!("upstream returned HTTP {}", status.as_u16()),
        ));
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
    let resolved = resolved_from_rows(provider, model).map_err(|error| {
        api_error(StatusCode::BAD_REQUEST, error.to_string())
    })?;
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
    let response = http_client()
        .post(url)
        .headers(headers)
        .json(&body)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    Ok(response.status())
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
}
