//! Provider usage/balance queries.
//!
//! The route is admin-only, uses the provider's currently effective credential
//! (API key or OAuth access token, refreshing when needed), calls fixed official
//! endpoints only, and never persists the usage snapshot.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::Json;
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::database::DbPool;
use crate::llm::{
    find_catalog_provider, get_provider_row, now_ms, sanitize_error_message, LlmProviderRow,
};
use crate::llm_oauth::{resolve_provider_auth_for_row, OAuthFlowState};

pub(crate) const PROVIDER_USAGE_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const MAX_PROVIDER_USAGE_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ProviderUsageQueryRequest {
    #[serde(rename = "providerId", alias = "provider_id", default)]
    pub provider_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ProviderUsageSpec {
    pub id: String,
    pub provider_name: String,
    pub endpoint: String,
}

impl ProviderUsageSpec {
    fn new(id: &str, provider_name: &str, endpoint: &str) -> Self {
        Self {
            id: id.to_string(),
            provider_name: provider_name.to_string(),
            endpoint: endpoint.to_string(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct ProviderUsageConfig {
    pub specs: Vec<ProviderUsageSpec>,
    pub client: Option<reqwest::Client>,
    pub timeout: Duration,
    pub max_response_bytes: usize,
}

impl ProviderUsageConfig {
    pub(crate) fn default_official() -> Self {
        Self {
            specs: vec![
                ProviderUsageSpec::new(
                    "deepseek",
                    "DeepSeek",
                    "https://api.deepseek.com/user/balance",
                ),
                ProviderUsageSpec::new(
                    "openrouter",
                    "OpenRouter",
                    "https://openrouter.ai/api/v1/key",
                ),
                ProviderUsageSpec::new(
                    "moonshotai",
                    "Moonshot AI",
                    "https://api.moonshot.ai/v1/users/me/balance",
                ),
                ProviderUsageSpec::new(
                    "moonshotai-cn",
                    "Moonshot AI CN",
                    "https://api.moonshot.cn/v1/users/me/balance",
                ),
                ProviderUsageSpec::new(
                    "vercel-ai-gateway",
                    "Vercel AI Gateway",
                    "https://ai-gateway.vercel.sh/v1/credits",
                ),
                ProviderUsageSpec::new(
                    "opencode-go",
                    "OpenCode Go",
                    "https://opencode.ai/zen/go/v1/usage",
                ),
                ProviderUsageSpec::new(
                    "kimi-coding",
                    "Kimi For Coding",
                    "https://api.kimi.com/coding/v1/usages",
                ),
                ProviderUsageSpec::new(
                    "minimax",
                    "MiniMax",
                    "https://api.minimax.io/v1/token_plan/remains",
                ),
                ProviderUsageSpec::new(
                    "minimax-cn",
                    "MiniMax CN",
                    "https://api.minimaxi.com/v1/token_plan/remains",
                ),
                ProviderUsageSpec::new(
                    "openai-codex",
                    "OpenAI Codex",
                    "https://chatgpt.com/backend-api/wham/usage",
                ),
            ],
            client: None,
            timeout: PROVIDER_USAGE_TIMEOUT,
            max_response_bytes: MAX_PROVIDER_USAGE_RESPONSE_BYTES,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_endpoint(mut self, provider_id: &str, endpoint: impl Into<String>) -> Self {
        let endpoint = endpoint.into();
        if let Some(spec) = self.specs.iter_mut().find(|spec| spec.id == provider_id) {
            spec.endpoint = endpoint;
        } else {
            self.specs.push(ProviderUsageSpec {
                id: provider_id.to_string(),
                provider_name: provider_id.to_string(),
                endpoint,
            });
        }
        self
    }

    #[cfg(test)]
    pub(crate) fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_max_response_bytes(mut self, max_response_bytes: usize) -> Self {
        self.max_response_bytes = max_response_bytes;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_client(mut self, client: reqwest::Client) -> Self {
        self.client = Some(client);
        self
    }
}

fn internal_error(error: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    tracing::error!("provider usage error: {error}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "detail": "Internal server error" })),
    )
}

fn unsupported_provider(provider_id: &str) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "unsupported_provider",
            "detail": format!("Provider usage is not supported for '{provider_id}'"),
        })),
    )
}

fn auth_unavailable(provider_id: &str, message: impl Into<String>) -> Value {
    json!({
        "providerId": provider_id,
        "status": "auth-unavailable",
        "message": sanitize_error_message(&message.into(), &[]),
    })
}

fn query_failed(provider_id: &str, message: impl Into<String>) -> Value {
    json!({
        "providerId": provider_id,
        "status": "query-failed",
        "message": sanitize_error_message(&message.into(), &[]),
    })
}

async fn find_provider_row_by_id_or_catalog(
    pool: &DbPool,
    canonical_id: &str,
) -> anyhow::Result<Option<LlmProviderRow>> {
    if let Some(row) = get_provider_row(pool, canonical_id).await? {
        return Ok(Some(row));
    }
    let rows: Vec<LlmProviderRow> = sqlx::query_as(
        "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
         auth_type, auth_version FROM llm_providers ORDER BY sort_order, id",
    )
    .fetch_all(pool)
    .await?;
    for row in rows {
        if row.id.eq_ignore_ascii_case(canonical_id) {
            return Ok(Some(row));
        }
        if let Some(catalog) = find_catalog_provider(
            Some(&row.id),
            Some(&row.name),
            Some(&row.name),
            Some(&row.base_url),
            Some(&row.api),
        ) {
            if catalog.id.eq_ignore_ascii_case(canonical_id) {
                return Ok(Some(row));
            }
        }
    }
    Ok(None)
}

async fn resolve_usage_target(
    pool: &DbPool,
    provider_id: &str,
    config: &ProviderUsageConfig,
) -> Result<(ProviderUsageSpec, Option<LlmProviderRow>), (StatusCode, Json<Value>)> {
    let raw_id = provider_id.trim();
    if raw_id.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "validation_error",
                "detail": "providerId is required",
                "field": "providerId",
            })),
        ));
    }

    if let Some(spec) = config
        .specs
        .iter()
        .find(|spec| spec.id.eq_ignore_ascii_case(raw_id))
    {
        let row = find_provider_row_by_id_or_catalog(pool, &spec.id)
            .await
            .map_err(internal_error)?;
        return Ok((spec.clone(), row));
    }

    // Also accept a stored provider row id (ActForce provider ids are usually
    // generated); resolve it back to the built-in catalog/usage family.
    let row = get_provider_row(pool, raw_id)
        .await
        .map_err(internal_error)?;
    let Some(row) = row else {
        return Err(unsupported_provider(raw_id));
    };
    let catalog = find_catalog_provider(
        Some(&row.id),
        Some(&row.name),
        Some(&row.name),
        Some(&row.base_url),
        Some(&row.api),
    );
    let Some(catalog) = catalog else {
        return Err(unsupported_provider(raw_id));
    };
    let Some(spec) = config
        .specs
        .iter()
        .find(|spec| spec.id.eq_ignore_ascii_case(&catalog.id))
    else {
        return Err(unsupported_provider(raw_id));
    };
    Ok((spec.clone(), Some(row)))
}

fn default_usage_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

enum UsageFetchError {
    Timeout,
    Transport,
    Http(u16),
    TooLarge,
}

async fn fetch_usage_body(
    client: &reqwest::Client,
    endpoint: &str,
    token: &str,
    max_bytes: usize,
) -> Result<String, UsageFetchError> {
    let response = client
        .get(endpoint)
        .bearer_auth(token)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                UsageFetchError::Timeout
            } else {
                UsageFetchError::Transport
            }
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(UsageFetchError::Http(status.as_u16()));
    }
    if let Some(length) = response.content_length() {
        if length > max_bytes as u64 {
            return Err(UsageFetchError::TooLarge);
        }
    }
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            if error.is_timeout() {
                UsageFetchError::Timeout
            } else {
                UsageFetchError::Transport
            }
        })?;
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(UsageFetchError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

pub(crate) async fn query_provider_usage(
    pool: &DbPool,
    oauth: &Arc<OAuthFlowState>,
    provider_id: &str,
    config: &ProviderUsageConfig,
) -> Result<Value, (StatusCode, Json<Value>)> {
    let (spec, provider_row) = resolve_usage_target(pool, provider_id, config).await?;
    let Some(provider_row) = provider_row else {
        return Ok(auth_unavailable(
            &spec.id,
            "This provider is not configured. Add credentials before querying usage.",
        ));
    };

    let resolution = match resolve_provider_auth_for_row(pool, &provider_row, Some(oauth)).await {
        Ok(resolution) => resolution,
        Err((message, _reauth)) => {
            return Ok(auth_unavailable(&spec.id, message));
        }
    };
    let token = resolution
        .access_token
        .clone()
        .or_else(|| resolution.api_key.clone())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let Some(token) = token else {
        return Ok(auth_unavailable(
            &spec.id,
            "No usable credentials are configured for this provider.",
        ));
    };

    let client = config
        .client
        .clone()
        .unwrap_or_else(|| default_usage_client(config.timeout));
    let fetched = tokio::time::timeout(
        config.timeout,
        fetch_usage_body(
            &client,
            &spec.endpoint,
            &token,
            config.max_response_bytes,
        ),
    )
    .await;
    let body = match fetched {
        Err(_) => {
            return Ok(query_failed(
                &spec.id,
                "The provider usage query timed out.",
            ))
        }
        Ok(Err(UsageFetchError::Timeout)) => {
            return Ok(query_failed(
                &spec.id,
                "The provider usage query timed out.",
            ))
        }
        Ok(Err(UsageFetchError::TooLarge)) => {
            return Ok(query_failed(
                &spec.id,
                "The provider usage response was too large.",
            ))
        }
        Ok(Err(UsageFetchError::Http(status))) => {
            return Ok(query_failed(
                &spec.id,
                format!("The provider usage query failed with HTTP {status}."),
            ))
        }
        Ok(Err(UsageFetchError::Transport)) => {
            return Ok(query_failed(
                &spec.id,
                "The provider usage query failed.",
            ))
        }
        Ok(Ok(body)) => body,
    };

    let payload: Value = match serde_json::from_str::<Value>(&body) {
        Ok(value) if value.is_object() || value.is_array() => value,
        _ => {
            return Ok(query_failed(
                &spec.id,
                "The provider usage response could not be parsed.",
            ))
        }
    };
    let (buckets, metrics) = usage_report(&spec.id, &payload);
    Ok(json!({
        "providerId": spec.id,
        "status": "ready",
        "report": {
            "providerId": spec.id,
            "providerName": spec.provider_name,
            "capturedAt": now_ms(),
            "buckets": buckets,
            "metrics": metrics,
        }
    }))
}

fn number_value(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse::<f64>().ok()))
}

pub(crate) fn usage_report(provider_id: &str, payload: &Value) -> (Vec<Value>, Vec<Value>) {
    let mut buckets = Vec::new();
    let mut metrics = Vec::new();
    match provider_id {
        "deepseek" => {
            if let Some(infos) = payload.get("balance_infos").and_then(Value::as_array) {
                for info in infos {
                    let currency = info
                        .get("currency")
                        .and_then(Value::as_str)
                        .unwrap_or("CNY");
                    let remaining = info
                        .get("total_balance")
                        .and_then(number_value);
                    buckets.push(json!({
                        "id": format!("balance-{currency}"),
                        "label": "Balance",
                        "remaining": remaining,
                        "unit": "currency",
                        "currency": currency,
                    }));
                }
            }
        }
        "openrouter" => {
            let data = payload.get("data").unwrap_or(payload);
            if let Some(usage) = data.get("usage").and_then(Value::as_f64) {
                metrics.push(json!({"id":"usage","label":"Usage","value":usage,"unit":"currency","currency":"USD"}));
            }
            if let Some(limit) = data.get("limit").and_then(Value::as_f64) {
                metrics.push(json!({"id":"limit","label":"Limit","value":limit,"unit":"currency","currency":"USD"}));
            }
        }
        "moonshotai" | "moonshotai-cn" => {
            let data = payload.get("data").unwrap_or(payload);
            let currency = if provider_id.ends_with("-cn") {
                "CNY"
            } else {
                "USD"
            };
            for (key, label) in [
                ("available_balance", "Available balance"),
                ("voucher_balance", "Voucher balance"),
                ("cash_balance", "Cash balance"),
            ] {
                if let Some(value) = data.get(key).and_then(number_value) {
                    metrics.push(json!({"id":key,"label":label,"value":value,"unit":"currency","currency":currency}));
                }
            }
        }
        "opencode-go" => {
            // Go reports only the used percentage of each fixed window plus a
            // reset timestamp. Turn them into buckets so the panel shows named
            // windows with reset times instead of three unlabeled "percent"
            // numbers from the generic fallback.
            let usage = payload
                .get("usage")
                .filter(|value| value.is_object())
                .unwrap_or(payload);
            let Some(windows) = usage.as_object() else {
                return (buckets, metrics);
            };
            let mut entries: Vec<(&String, &Value)> = windows.iter().collect();
            entries.sort_by_key(|(id, _)| match id.as_str() {
                "rolling" => 0,
                "weekly" => 1,
                "monthly" => 2,
                _ => 3,
            });
            for (id, raw) in entries {
                let Some(window) = raw.as_object() else {
                    continue;
                };
                let percent = ["percent", "usagePercent", "usage_percent"]
                    .iter()
                    .find_map(|key| window.get(*key).and_then(Value::as_f64))
                    .filter(|value| *value >= 0.0);
                let Some(percent) = percent else {
                    continue;
                };
                let used = percent.clamp(0.0, 100.0);
                let label = match id.as_str() {
                    "rolling" => "Rolling",
                    "weekly" => "Weekly",
                    "monthly" => "Monthly",
                    _ => id.as_str(),
                };
                let mut bucket = json!({
                    "id": id,
                    "label": label,
                    "used": used,
                    "remaining": 100.0 - used,
                    "limit": 100,
                    "unit": "percent",
                });
                let resets_at = ["resetsAt", "resetAt", "resets_at", "reset_at"]
                    .iter()
                    .find_map(|key| window.get(*key).and_then(usage_epoch_seconds));
                if let Some(resets_at) = resets_at {
                    bucket["resetsAt"] = json!(resets_at);
                }
                buckets.push(bucket);
            }
        }
        _ => {
            collect_usage_numbers(payload, "", &mut metrics);
        }
    }
    (buckets, metrics)
}

fn usage_epoch_seconds(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_f64() {
        return Some(if number >= 1_000_000_000_000.0 {
            (number / 1_000.0) as i64
        } else {
            number as i64
        });
    }
    let text = value.as_str()?.trim();
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp())
}

fn collect_usage_numbers(value: &Value, prefix: &str, metrics: &mut Vec<Value>) {
    if metrics.len() >= 20 {
        return;
    }
    if let Some(object) = value.as_object() {
        for (key, value) in object {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            if let Some(number) = value.as_f64() {
                metrics.push(json!({"id": path, "label": key, "value": number}));
            } else if value.is_object() || value.is_array() {
                collect_usage_numbers(value, &path, metrics);
            }
        }
    } else if let Some(array) = value.as_array() {
        for (index, value) in array.iter().take(5).enumerate() {
            collect_usage_numbers(value, &format!("{prefix}.{index}"), metrics);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode as HttpStatus};
    use axum::response::{IntoResponse, Response};
    use axum::Router;
    use serde_json::json;
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    use crate::llm::{create_provider, save_provider_oauth_credential, ProviderCreate};
    use crate::llm_oauth::{
        OAuthAppliedAuth, OAuthError, OAuthFlowState, OAuthStep, OAuthTokens, ProviderOAuthAdapter,
    };
    use crate::stream::StreamHub;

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

    fn admin_token() -> String {
        crate::auth::test_access_token("admin-usage", "admin")
    }

    fn user_token() -> String {
        crate::auth::test_access_token("user-usage", "user")
    }

    async fn call(
        app: &Router,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (HttpStatus, Value) {
        let mut builder = Request::builder().method(Method::POST).uri(uri);
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        let body = match body {
            Some(value) => {
                builder = builder.header("content-type", "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let response = app.clone().oneshot(builder.body(body).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    #[derive(Clone)]
    struct CapturedRequest {
        method: String,
        path: String,
        headers: BTreeMap<String, String>,
    }

    #[derive(Clone)]
    struct MockState {
        status: u16,
        body: String,
        delay: Duration,
        redirect_to: Option<String>,
        requests: Arc<Mutex<Vec<CapturedRequest>>>,
    }

    async fn mock_dispatch(
        axum::extract::State(state): axum::extract::State<MockState>,
        req: Request<Body>,
    ) -> Response {
        let headers = req
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                Some((name.as_str().to_ascii_lowercase(), value.to_str().ok()?.to_string()))
            })
            .collect();
        state.requests.lock().unwrap().push(CapturedRequest {
            method: req.method().to_string(),
            path: req.uri().path().to_string(),
            headers,
        });
        if !state.delay.is_zero() {
            tokio::time::sleep(state.delay).await;
        }
        if let Some(location) = &state.redirect_to {
            return (
                axum::http::StatusCode::FOUND,
                [(axum::http::header::LOCATION, location.clone())],
            )
                .into_response();
        }
        let status = axum::http::StatusCode::from_u16(state.status)
            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        (
            status,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            state.body.clone(),
        )
            .into_response()
    }

    struct MockServer {
        base: String,
        requests: Arc<Mutex<Vec<CapturedRequest>>>,
    }

    impl MockServer {
        async fn spawn(status: u16, body: impl Into<String>, delay: Duration) -> Self {
            let requests = Arc::new(Mutex::new(Vec::new()));
            let state = MockState {
                status,
                body: body.into(),
                delay,
                redirect_to: None,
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
                requests,
            }
        }

        async fn spawn_redirect(location: String) -> Self {
            let requests = Arc::new(Mutex::new(Vec::new()));
            let state = MockState {
                status: 200,
                body: "{}".into(),
                delay: Duration::ZERO,
                redirect_to: Some(location),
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
                requests,
            }
        }

        fn requests(&self) -> Vec<CapturedRequest> {
            self.requests.lock().unwrap().clone()
        }
    }

    async fn create_usage_provider(
        pool: &DbPool,
        name: &str,
        base_url: &str,
        api_key: &str,
    ) -> crate::llm::ProviderView {
        create_provider(
            pool,
            ProviderCreate {
                name: name.to_string(),
                api: Some("openai-completions".to_string()),
                base_url: base_url.to_string(),
                api_key: Some(api_key.to_string()),
                headers: None,
                compat: None,
                is_enabled: Some(true),
                sort_order: None,
            },
            "admin-usage",
        )
        .await
        .unwrap()
    }

    #[test]
    fn usage_report_normalizes_provider_families() {
        let (buckets, metrics) = usage_report(
            "deepseek",
            &json!({
                "balance_infos": [
                    {"currency": "CNY", "total_balance": "12.50"},
                    {"currency": "USD", "total_balance": "3.25"}
                ]
            }),
        );
        assert_eq!(buckets.len(), 2);
        assert_eq!(buckets[0]["id"], "balance-CNY");
        assert_eq!(buckets[0]["remaining"], 12.5);
        assert_eq!(buckets[0]["unit"], "currency");
        assert_eq!(buckets[0]["currency"], "CNY");
        assert_eq!(buckets[1]["currency"], "USD");
        assert!(metrics.is_empty());

        let (buckets, metrics) = usage_report(
            "openrouter",
            &json!({"data": {"usage": 1.5, "limit": 10.0}}),
        );
        assert!(buckets.is_empty());
        assert_eq!(metrics.len(), 2);
        assert_eq!(metrics[0]["id"], "usage");
        assert_eq!(metrics[0]["unit"], "currency");
        assert_eq!(metrics[0]["currency"], "USD");
        assert_eq!(metrics[1]["id"], "limit");

        let (buckets, metrics) = usage_report(
            "opencode-go",
            &json!({
                "usage": {
                    "rolling": {"percent": 3, "resetsAt": "2026-09-14T05:53:50.774Z"},
                    "weekly": {"percent": 1, "resets_at": 1789000000},
                    "monthly": {"usagePercent": 98}
                }
            }),
        );
        assert!(metrics.is_empty());
        assert_eq!(buckets.len(), 3);
        assert_eq!(buckets[0]["id"], "rolling");
        assert_eq!(buckets[0]["used"], 3.0);
        assert_eq!(buckets[0]["remaining"], 97.0);
        assert_eq!(buckets[0]["limit"], 100);
        assert_eq!(buckets[0]["unit"], "percent");
        assert!(buckets[0]["resetsAt"].as_i64().is_some());
        assert_eq!(buckets[1]["resetsAt"], 1789000000);
        assert_eq!(buckets[2]["remaining"], 2.0);

        let (buckets, metrics) = usage_report(
            "moonshotai-cn",
            &json!({"data": {"available_balance": 8.0, "voucher_balance": 2.0}}),
        );
        assert!(buckets.is_empty());
        assert_eq!(metrics.len(), 2);
        assert_eq!(metrics[0]["currency"], "CNY");
        assert_eq!(metrics[0]["id"], "available_balance");

        let (buckets, metrics) = usage_report(
            "moonshotai",
            &json!({"available_balance": 8.0}),
        );
        assert!(buckets.is_empty());
        assert_eq!(metrics[0]["currency"], "USD");

        for (provider, payload) in [
            (
                "kimi-coding",
                json!({"usage": {"limit": 100, "used": 25}, "remaining": 75}),
            ),
            (
                "minimax",
                json!({"model_remains": [{"current_interval_total_count": 100, "current_interval_usage_count": 10}]}),
            ),
            (
                "vercel-ai-gateway",
                json!({"balance": 4.2, "total_used": 1.8}),
            ),
        ] {
            let (buckets, metrics) = usage_report(provider, &payload);
            assert!(buckets.is_empty(), "{provider}");
            assert!(!metrics.is_empty(), "{provider}");
            assert!(metrics.iter().all(|metric| metric["id"].is_string()), "{provider}");
        }
    }

    #[tokio::test]
    async fn route_requires_admin_and_rejects_unsupported_provider() {
        let pool = test_pool().await;
        let state = crate::llm::LlmState::new(
            pool.clone(),
            Arc::new(OAuthFlowState::new(pool.clone(), Arc::new(StreamHub::new()))),
        );
        let app = Router::new().nest("/api/llm", crate::llm::router().with_state(state));

        let (status, _) = call(
            &app,
            "/api/llm/provider-usage/query",
            None,
            Some(json!({"providerId": "deepseek"})),
        )
        .await;
        assert_eq!(status, HttpStatus::UNAUTHORIZED);

        let (status, _) = call(
            &app,
            "/api/llm/provider-usage/query",
            Some(&user_token()),
            Some(json!({"providerId": "deepseek"})),
        )
        .await;
        assert_eq!(status, HttpStatus::FORBIDDEN);

        let (status, body) = call(
            &app,
            "/api/llm/provider-usage/query",
            Some(&admin_token()),
            Some(json!({"providerId": "not-a-provider"})),
        )
        .await;
        assert_eq!(status, HttpStatus::BAD_REQUEST);
        assert_eq!(body["error"], "unsupported_provider");
        assert!(body["detail"].as_str().unwrap().contains("not-a-provider"));

        let (status, body) = call(
            &app,
            "/api/llm/provider-usage/query",
            Some(&admin_token()),
            Some(json!({"provider_id": "deepseek"})),
        )
        .await;
        assert_eq!(status, HttpStatus::OK);
        assert_eq!(body["providerId"], "deepseek");
        assert_eq!(body["status"], "auth-unavailable");
        assert!(body["message"].is_string());
    }

    #[tokio::test]
    async fn route_queries_fixed_endpoint_with_api_key_and_normalizes() {
        let pool = test_pool().await;
        let server = MockServer::spawn(
            200,
            json!({
                "balance_infos": [{"currency": "USD", "total_balance": "9.99"}]
            })
            .to_string(),
            Duration::ZERO,
        )
        .await;
        let provider = create_usage_provider(
            &pool,
            "DeepSeek",
            "https://api.deepseek.com",
            "deepseek-secret-key",
        )
        .await;
        let config = ProviderUsageConfig::default_official()
            .with_endpoint("deepseek", format!("{}/user/balance", server.base));
        let state = crate::llm::LlmState::new(
            pool.clone(),
            Arc::new(OAuthFlowState::new(pool.clone(), Arc::new(StreamHub::new()))),
        )
        .with_provider_usage_config(config);
        let app = Router::new().nest("/api/llm", crate::llm::router().with_state(state));

        // Both canonical provider id and stored row id resolve to the same family.
        for provider_id in ["deepseek", provider.id.as_str()] {
            let (status, body) = call(
                &app,
                "/api/llm/provider-usage/query",
                Some(&admin_token()),
                Some(json!({"providerId": provider_id})),
            )
            .await;
            assert_eq!(status, HttpStatus::OK, "{body}");
            assert_eq!(body["status"], "ready");
            assert_eq!(body["providerId"], "deepseek");
            assert_eq!(body["report"]["providerId"], "deepseek");
            assert_eq!(body["report"]["providerName"], "DeepSeek");
            assert!(body["report"]["capturedAt"].as_i64().is_some());
            assert_eq!(body["report"]["buckets"][0]["id"], "balance-USD");
            assert_eq!(body["report"]["buckets"][0]["remaining"], 9.99);
            assert_eq!(body["report"]["metrics"], json!([]));
        }

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        for request in requests {
            assert_eq!(request.method, "GET");
            assert_eq!(request.path, "/user/balance");
            assert_eq!(
                request.headers.get("authorization").map(String::as_str),
                Some("Bearer deepseek-secret-key")
            );
        }
        let serialized = serde_json::to_string(&provider).unwrap();
        assert!(!serialized.contains("deepseek-secret-key"));
    }

    #[tokio::test]
    async fn route_failures_are_redacted_and_bounded() {
        let pool = test_pool().await;
        let secret = "super-secret-usage-key";
        create_usage_provider(
            &pool,
            "OpenRouter",
            "https://openrouter.ai/api",
            secret,
        )
        .await;

        // Non-2xx upstream with the secret echoed in the body.
        let error_server = MockServer::spawn(
            401,
            json!({"error": format!("invalid key {secret}")}).to_string(),
            Duration::ZERO,
        )
        .await;
        let config = ProviderUsageConfig::default_official()
            .with_endpoint("openrouter", format!("{}/api/v1/key", error_server.base));
        let state = crate::llm::LlmState::new(
            pool.clone(),
            Arc::new(OAuthFlowState::new(pool.clone(), Arc::new(StreamHub::new()))),
        )
        .with_provider_usage_config(config);
        let app = Router::new().nest("/api/llm", crate::llm::router().with_state(state));
        let (status, body) = call(
            &app,
            "/api/llm/provider-usage/query",
            Some(&admin_token()),
            Some(json!({"providerId": "openrouter"})),
        )
        .await;
        assert_eq!(status, HttpStatus::OK);
        assert_eq!(body["status"], "query-failed");
        assert!(body["message"].as_str().unwrap().contains("401"));
        assert!(!body.to_string().contains(secret));

        // Invalid JSON parse failure.
        let invalid_server = MockServer::spawn(200, "not-json".to_string(), Duration::ZERO).await;
        let config = ProviderUsageConfig::default_official()
            .with_endpoint("openrouter", format!("{}/api/v1/key", invalid_server.base));
        let state = crate::llm::LlmState::new(
            pool.clone(),
            Arc::new(OAuthFlowState::new(pool.clone(), Arc::new(StreamHub::new()))),
        )
        .with_provider_usage_config(config);
        let app = Router::new().nest("/api/llm", crate::llm::router().with_state(state));
        let (_, body) = call(
            &app,
            "/api/llm/provider-usage/query",
            Some(&admin_token()),
            Some(json!({"providerId": "openrouter"})),
        )
        .await;
        assert_eq!(body["status"], "query-failed");
        assert!(body["message"].as_str().unwrap().contains("parsed"));

        // Oversized response (cap injected small for the test).
        let large_server = MockServer::spawn(
            200,
            json!({"padding": "x".repeat(512)}).to_string(),
            Duration::ZERO,
        )
        .await;
        let config = ProviderUsageConfig::default_official()
            .with_endpoint("openrouter", format!("{}/api/v1/key", large_server.base))
            .with_max_response_bytes(128);
        let state = crate::llm::LlmState::new(
            pool.clone(),
            Arc::new(OAuthFlowState::new(pool.clone(), Arc::new(StreamHub::new()))),
        )
        .with_provider_usage_config(config);
        let app = Router::new().nest("/api/llm", crate::llm::router().with_state(state));
        let (_, body) = call(
            &app,
            "/api/llm/provider-usage/query",
            Some(&admin_token()),
            Some(json!({"providerId": "openrouter"})),
        )
        .await;
        assert_eq!(body["status"], "query-failed");
        assert!(body["message"].as_str().unwrap().contains("large"));

        // Timeout.
        let slow_server = MockServer::spawn(
            200,
            json!({"data": {"usage": 1}}).to_string(),
            Duration::from_millis(500),
        )
        .await;
        let config = ProviderUsageConfig::default_official()
            .with_endpoint("openrouter", format!("{}/api/v1/key", slow_server.base))
            .with_timeout(Duration::from_millis(100));
        let state = crate::llm::LlmState::new(
            pool.clone(),
            Arc::new(OAuthFlowState::new(pool.clone(), Arc::new(StreamHub::new()))),
        )
        .with_provider_usage_config(config);
        let app = Router::new().nest("/api/llm", crate::llm::router().with_state(state));
        let started = Instant::now();
        let (_, body) = call(
            &app,
            "/api/llm/provider-usage/query",
            Some(&admin_token()),
            Some(json!({"providerId": "openrouter"})),
        )
        .await;
        assert_eq!(body["status"], "query-failed");
        assert!(body["message"].as_str().unwrap().contains("timed out"));
        assert!(started.elapsed() < Duration::from_millis(450));
        assert!(!body.to_string().contains(secret));

        // Redirects are not followed.
        let target = MockServer::spawn(
            200,
            json!({"data": {"usage": 99}}).to_string(),
            Duration::ZERO,
        )
        .await;
        let redirect = MockServer::spawn_redirect(format!("{}/api/v1/key", target.base)).await;
        let config = ProviderUsageConfig::default_official()
            .with_endpoint("openrouter", format!("{}/api/v1/key", redirect.base));
        let state = crate::llm::LlmState::new(
            pool.clone(),
            Arc::new(OAuthFlowState::new(pool.clone(), Arc::new(StreamHub::new()))),
        )
        .with_provider_usage_config(config);
        let app = Router::new().nest("/api/llm", crate::llm::router().with_state(state));
        let (_, body) = call(
            &app,
            "/api/llm/provider-usage/query",
            Some(&admin_token()),
            Some(json!({"providerId": "openrouter"})),
        )
        .await;
        assert_eq!(body["status"], "query-failed");
        assert!(target.requests().is_empty(), "redirect target must not be requested");
    }

    struct UsageOAuthAdapter {
        fail: bool,
    }

    #[async_trait]
    impl ProviderOAuthAdapter for UsageOAuthAdapter {
        fn provider_id(&self) -> &'static str {
            "kimi-coding"
        }
        fn api(&self) -> &'static str {
            "openai-completions"
        }
        async fn start(&self) -> Result<OAuthStep, OAuthError> {
            Err(OAuthError::new("not used"))
        }
        async fn refresh(&self, credential: &Value) -> Result<OAuthTokens, OAuthError> {
            if self.fail {
                let access = credential
                    .get("access_token")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let refresh = credential
                    .get("refresh_token")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Err(OAuthError::new(format!(
                    "refresh rejected for {access} and {refresh}"
                )))
            } else {
                Ok(OAuthTokens {
                    access_token: "refreshed-kimi-access".into(),
                    refresh_token: Some("refreshed-kimi-refresh".into()),
                    expires_in_seconds: Some(3600),
                    expires_at_ms: None,
                    account_label: Some("kimi@example.com".into()),
                    extra: Default::default(),
                })
            }
        }
        fn apply_auth(&self, credential: &Value, _base_url: &str) -> OAuthAppliedAuth {
            let mut headers = BTreeMap::new();
            let token = credential
                .get("access_token")
                .and_then(Value::as_str)
                .unwrap_or_default();
            headers.insert("Authorization".into(), format!("Bearer {token}"));
            OAuthAppliedAuth {
                headers,
                base_url: None,
                params: BTreeMap::new(),
            }
        }
    }

    async fn oauth_provider(pool: &DbPool, name: &str, expires_at: i64) -> String {
        let provider = create_usage_provider(
            pool,
            name,
            "https://api.kimi.com/coding/v1",
            "placeholder",
        )
        .await;
        save_provider_oauth_credential(
            pool,
            &provider.id,
            &json!({
                "type": "oauth",
                "provider": "kimi-coding",
                "access_token": "kimi-old-access",
                "refresh_token": "kimi-old-refresh",
            }),
            Some(expires_at),
            Some("kimi@example.com"),
        )
        .await
        .unwrap();
        provider.id
    }

    #[tokio::test]
    async fn oauth_usage_refreshes_token_and_handles_refresh_failure() {
        let pool = test_pool().await;
        let server = MockServer::spawn(
            200,
            json!({"usage": {"limit": 100, "used": 12}}).to_string(),
            Duration::ZERO,
        )
        .await;
        let provider_id = oauth_provider(&pool, "Kimi Coding", now_ms() + 60_000).await;
        let oauth = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            Arc::new(StreamHub::new()),
            vec![Arc::new(UsageOAuthAdapter { fail: false }) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let config = ProviderUsageConfig::default_official()
            .with_endpoint("kimi-coding", format!("{}/coding/v1/usages", server.base));
        let state = crate::llm::LlmState::new(pool.clone(), oauth).with_provider_usage_config(config);
        let app = Router::new().nest("/api/llm", crate::llm::router().with_state(state));

        let (status, body) = call(
            &app,
            "/api/llm/provider-usage/query",
            Some(&admin_token()),
            Some(json!({"providerId": provider_id})),
        )
        .await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        assert_eq!(body["status"], "ready");
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].headers.get("authorization").map(String::as_str),
            Some("Bearer refreshed-kimi-access")
        );
        let text = body.to_string();
        assert!(!text.contains("kimi-old-access"));
        assert!(!text.contains("kimi-old-refresh"));
        assert!(!text.contains("refreshed-kimi-access"));
        assert!(!text.contains("refreshed-kimi-refresh"));

        // Refresh failure becomes auth-unavailable and never leaks tokens.
        let provider2 = oauth_provider(&pool, "Kimi Coding Two", now_ms() + 60_000).await;
        let oauth_fail = Arc::new(OAuthFlowState::with_adapters(
            pool.clone(),
            Arc::new(StreamHub::new()),
            vec![Arc::new(UsageOAuthAdapter { fail: true }) as Arc<dyn ProviderOAuthAdapter>],
        ));
        let config = ProviderUsageConfig::default_official()
            .with_endpoint("kimi-coding", format!("{}/coding/v1/usages", server.base));
        let state =
            crate::llm::LlmState::new(pool.clone(), oauth_fail).with_provider_usage_config(config);
        let app = Router::new().nest("/api/llm", crate::llm::router().with_state(state));
        let (status, body) = call(
            &app,
            "/api/llm/provider-usage/query",
            Some(&admin_token()),
            Some(json!({"providerId": provider2})),
        )
        .await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        assert_eq!(body["status"], "auth-unavailable");
        let text = body.to_string();
        assert!(text.contains("login required") || text.contains("requires login"));
        for secret in [
            "kimi-old-access",
            "kimi-old-refresh",
            "refreshed-kimi-access",
            "refreshed-kimi-refresh",
        ] {
            assert!(!text.contains(secret), "{text}");
        }
    }

    #[test]
    fn default_usage_specs_cover_fixed_official_endpoints() {
        let config = ProviderUsageConfig::default_official();
        let ids: Vec<&str> = config.specs.iter().map(|spec| spec.id.as_str()).collect();
        for expected in [
            "deepseek",
            "openrouter",
            "moonshotai",
            "moonshotai-cn",
            "minimax",
            "minimax-cn",
            "vercel-ai-gateway",
            "opencode-go",
            "kimi-coding",
        ] {
            assert!(ids.contains(&expected), "missing {expected}");
        }
        for spec in &config.specs {
            assert!(spec.endpoint.starts_with("https://"), "{}", spec.endpoint);
        }
    }
}
