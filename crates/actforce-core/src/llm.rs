//! Online LLM provider/model registry.
//!
//! This module owns the admin-side CRUD, the user-facing model catalog, and the
//! runtime resolver. LangPower / local inference is intentionally out of scope.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::{
    extract::{Path, State},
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

fn messages_endpoint(api: &str, base_url: &str) -> String {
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
        grouped.entry(row.provider_id.clone()).or_default().push(CatalogModelView {
            id: row.id.clone(),
            model_id: row.model_id.clone(),
            name: row.name.clone(),
            context_window: row.context_window,
            max_tokens: row.max_tokens,
            reasoning: row.reasoning,
            input,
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
    if let Some(model_id) = model_id.filter(|value| !value.trim().is_empty()) {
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
    resolve_model_choice(pool, None).await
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

#[derive(Debug, Clone, Serialize)]
pub struct ProviderPresetModel {
    pub model_id: String,
    pub name: String,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    pub reasoning: bool,
    pub input: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderPreset {
    pub id: String,
    pub name: String,
    pub api: String,
    pub base_url: String,
    pub models: Vec<ProviderPresetModel>,
}

fn preset_model(
    model_id: &str,
    name: &str,
    context_window: i64,
    max_tokens: i64,
    reasoning: bool,
    image: bool,
) -> ProviderPresetModel {
    ProviderPresetModel {
        model_id: model_id.to_string(),
        name: name.to_string(),
        context_window: Some(context_window),
        max_tokens: Some(max_tokens),
        reasoning,
        input: if image {
            vec!["text".to_string(), "image".to_string()]
        } else {
            vec!["text".to_string()]
        },
    }
}

/// Offline, curated provider presets.
///
/// These are starting points for the "Add provider" picker. They never fetch
/// anything: base URLs, protocols and common model ids are compiled in, and the
/// admin can edit every field after selecting one.
pub fn provider_presets() -> Vec<ProviderPreset> {
    fn p(
        id: &str,
        name: &str,
        api: &str,
        base_url: &str,
        models: Vec<ProviderPresetModel>,
    ) -> ProviderPreset {
        ProviderPreset {
            id: id.to_string(),
            name: name.to_string(),
            api: api.to_string(),
            base_url: base_url.to_string(),
            models,
        }
    }

    vec![
        p("openai", "OpenAI", "openai-completions", "https://api.openai.com/v1", vec![
            preset_model("gpt-4.1", "GPT-4.1", 1_047_576, 32_768, false, true),
            preset_model("gpt-4.1-mini", "GPT-4.1 mini", 1_047_576, 32_768, false, true),
            preset_model("o3", "o3", 200_000, 100_000, true, true),
            preset_model("o4-mini", "o4-mini", 200_000, 100_000, true, true),
        ]),
        p("anthropic", "Anthropic", "anthropic-messages", "https://api.anthropic.com", vec![
            preset_model("claude-sonnet-4-5", "Claude Sonnet 4.5", 200_000, 64_000, true, true),
            preset_model("claude-opus-4-1", "Claude Opus 4.1", 200_000, 32_000, true, true),
            preset_model("claude-haiku-4-5", "Claude Haiku 4.5", 200_000, 64_000, true, true),
        ]),
        p("deepseek", "DeepSeek", "openai-completions", "https://api.deepseek.com/v1", vec![
            preset_model("deepseek-chat", "DeepSeek Chat", 128_000, 8_192, false, false),
            preset_model("deepseek-reasoner", "DeepSeek Reasoner", 128_000, 32_768, true, false),
        ]),
        p("openrouter", "OpenRouter", "openai-completions", "https://openrouter.ai/api/v1", vec![
            preset_model("openrouter/auto", "OpenRouter Auto", 128_000, 16_384, false, true),
            preset_model("openai/gpt-4.1", "GPT-4.1 (OpenRouter)", 1_047_576, 32_768, false, true),
            preset_model("anthropic/claude-sonnet-4.5", "Claude Sonnet 4.5 (OpenRouter)", 200_000, 64_000, true, true),
        ]),
        p("groq", "Groq", "openai-completions", "https://api.groq.com/openai/v1", vec![
            preset_model("llama-3.3-70b-versatile", "Llama 3.3 70B", 131_072, 32_768, false, false),
            preset_model("openai/gpt-oss-120b", "GPT-OSS 120B", 131_072, 32_768, true, false),
        ]),
        p("mistral", "Mistral", "openai-completions", "https://api.mistral.ai/v1", vec![
            preset_model("mistral-large-latest", "Mistral Large", 128_000, 32_768, false, false),
            preset_model("mistral-small-latest", "Mistral Small", 128_000, 32_768, false, false),
        ]),
        p("moonshotai", "Moonshot AI", "openai-completions", "https://api.moonshot.cn/v1", vec![
            preset_model("moonshot-v1-8k", "Moonshot 8K", 8_192, 4_096, false, false),
            preset_model("moonshot-v1-32k", "Moonshot 32K", 32_768, 8_192, false, false),
            preset_model("moonshot-v1-128k", "Moonshot 128K", 131_072, 16_384, false, false),
        ]),
        p("xai", "xAI", "openai-completions", "https://api.x.ai/v1", vec![
            preset_model("grok-4", "Grok 4", 256_000, 64_000, true, true),
            preset_model("grok-3-mini", "Grok 3 mini", 131_072, 32_768, true, false),
        ]),
        p("together", "Together AI", "openai-completions", "https://api.together.xyz/v1", vec![
            preset_model("meta-llama/Llama-3.3-70B-Instruct-Turbo", "Llama 3.3 70B Turbo", 131_072, 8_192, false, false),
        ]),
        p("fireworks", "Fireworks AI", "openai-completions", "https://api.fireworks.ai/inference/v1", vec![
            preset_model("accounts/fireworks/models/llama-v3p3-70b-instruct", "Llama 3.3 70B", 131_072, 16_384, false, false),
        ]),
        p("cerebras", "Cerebras", "openai-completions", "https://api.cerebras.ai/v1", vec![
            preset_model("llama-3.3-70b", "Llama 3.3 70B", 131_072, 32_768, false, false),
        ]),
        p("qwen", "Qwen (DashScope)", "openai-completions", "https://dashscope.aliyuncs.com/compatible-mode/v1", vec![
            preset_model("qwen-max", "Qwen Max", 131_072, 8_192, false, false),
            preset_model("qwen-plus", "Qwen Plus", 131_072, 8_192, false, false),
        ]),
        p("zai", "Z.AI", "openai-completions", "https://api.z.ai/api/paas/v4", vec![
            preset_model("glm-4.6", "GLM-4.6", 200_000, 128_000, true, false),
            preset_model("glm-4.5-air", "GLM-4.5 Air", 131_072, 32_768, true, false),
        ]),
        p("minimax", "MiniMax", "openai-completions", "https://api.minimax.io/v1", vec![
            preset_model("MiniMax-M2.1", "MiniMax M2.1", 204_800, 32_768, true, false),
        ]),
    ]
}

#[derive(Clone)]
pub struct LlmState {
    pub db_pool: DbPool,
}

pub fn router() -> Router<LlmState> {
    Router::new()
        .route("/provider-presets", get(provider_presets_handler))
        .route("/providers", get(list_providers_handler).post(create_provider_handler))
        .route(
            "/providers/{id}",
            patch(update_provider_handler).delete(delete_provider_handler),
        )
        .route("/providers/{id}/models", get(list_provider_models_handler).post(create_model_handler))
        .route("/providers/{id}/models/import", post(import_models_handler))
        .route("/providers/{id}/test", post(test_provider_handler))
        .route("/providers/{id}/discover", post(discover_models_handler))
        .route("/models/{id}", patch(update_model_handler).delete(delete_model_handler))
        .route("/models/{id}/test", post(test_model_handler))
        .route("/models/{id}/default", post(set_default_handler))
        .route("/catalog", get(catalog_handler))
}

async fn provider_presets_handler(headers: HeaderMap) -> ApiResult<Json<Value>> {
    require_admin(&headers)?;
    Ok(Json(json!({ "presets": provider_presets() })))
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

fn parse_discovered_models(body: &str) -> Vec<(String, Option<String>)> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let items = value
        .get("data")
        .or_else(|| value.get("models"))
        .and_then(Value::as_array)
        .or_else(|| value.as_array());
    let Some(items) = items else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let id = item
            .get("id")
            .or_else(|| item.get("name"))
            .or_else(|| item.get("model"))
            .and_then(Value::as_str);
        let Some(id) = id else { continue };
        let name = item
            .get("display_name")
            .or_else(|| item.get("displayName"))
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .map(|value| value.to_string());
        out.push((id.to_string(), name));
        if out.len() >= 500 {
            break;
        }
    }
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
        .map(|(model_id, name)| {
            json!({
                "model_id": model_id,
                "name": name,
                "already_added": existing.contains(&model_id),
            })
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
        assert!(resolve_session_model(&pool, None, Some("gpt-a")).await.is_ok());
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
