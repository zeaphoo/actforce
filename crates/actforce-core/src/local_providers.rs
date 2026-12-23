//! Read-only probing of fixed loopback model runtimes.
//!
//! The route never accepts a target from the client: it only asks the fixed
//! loopback presets below, sends no credentials, follows no redirects, uses no
//! proxy and bounds every request as well as the whole sweep.

use std::time::Duration;

use futures::future::join_all;
use futures::StreamExt;
use serde::Serialize;
use serde_json::Value;

pub(crate) const ITEM_TIMEOUT: Duration = Duration::from_millis(1_000);
pub(crate) const TOTAL_TIMEOUT: Duration = Duration::from_millis(3_000);
pub(crate) const MAX_RESPONSE_BYTES: usize = 512 * 1024;
pub(crate) const SAMPLE_MODELS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProbeMode {
    Fixed,
    Ollama,
    /// llama.cpp, LocalAI and generic OpenAI-compatible servers share 8080.
    Shared8080,
}

#[derive(Debug, Clone)]
pub(crate) struct ProbeSpec {
    pub kind: &'static str,
    pub name: &'static str,
    pub base_url: String,
    pub mode: ProbeMode,
}

impl ProbeSpec {
    pub(crate) fn fixed(
        kind: &'static str,
        name: &'static str,
        base_url: impl Into<String>,
        mode: ProbeMode,
    ) -> Self {
        Self {
            kind,
            name,
            base_url: base_url.into(),
            mode,
        }
    }
}

/// The fixed loopback presets the route probes. Port 8080 appears once for
/// llama.cpp/LocalAI/generic OpenAI-compatible and is classified by response.
pub(crate) fn default_specs() -> Vec<ProbeSpec> {
    vec![
        ProbeSpec::fixed(
            "ollama",
            "Ollama",
            "http://127.0.0.1:11434",
            ProbeMode::Ollama,
        ),
        ProbeSpec::fixed(
            "lm-studio",
            "LM Studio",
            "http://127.0.0.1:1234",
            ProbeMode::Fixed,
        ),
        ProbeSpec::fixed(
            "openai-compatible",
            "OpenAI-compatible local service",
            "http://127.0.0.1:8080",
            ProbeMode::Shared8080,
        ),
        ProbeSpec::fixed("vllm", "vLLM", "http://127.0.0.1:8000", ProbeMode::Fixed),
        ProbeSpec::fixed(
            "sglang",
            "SGLang",
            "http://127.0.0.1:30000",
            ProbeMode::Fixed,
        ),
    ]
}

#[derive(Clone)]
pub(crate) struct LocalProbeConfig {
    pub specs: Vec<ProbeSpec>,
    pub item_timeout: Duration,
    pub total_timeout: Duration,
    pub max_response_bytes: usize,
    pub client: Option<reqwest::Client>,
}

impl LocalProbeConfig {
    pub(crate) fn default_config() -> Self {
        Self {
            specs: default_specs(),
            item_timeout: ITEM_TIMEOUT,
            total_timeout: TOTAL_TIMEOUT,
            max_response_bytes: MAX_RESPONSE_BYTES,
            client: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_specs(mut self, specs: Vec<ProbeSpec>) -> Self {
        self.specs = specs;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_timeouts(mut self, item_timeout: Duration, total_timeout: Duration) -> Self {
        self.item_timeout = item_timeout;
        self.total_timeout = total_timeout;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeError {
    Unreachable,
    Timeout,
    HttpStatus,
    InvalidResponse,
}

impl ProbeError {
    fn as_str(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::HttpStatus => "http_error",
            Self::InvalidResponse => "invalid_response",
        }
    }
}

#[derive(Debug, Clone)]
struct ProbeModel {
    id: String,
    name: Option<String>,
}

#[derive(Debug, Clone)]
struct ModelListing {
    models: Vec<ProbeModel>,
    markers: String,
}

#[derive(Debug, Clone)]
struct ProbeOutcome {
    kind: String,
    name: String,
    base_url: String,
    error: Option<&'static str>,
    models: Vec<ProbeModel>,
}

impl ProbeOutcome {
    fn ok(spec: &ProbeSpec, kind: &str, name: &str, models: Vec<ProbeModel>) -> Self {
        Self {
            kind: kind.to_string(),
            name: name.to_string(),
            base_url: spec.base_url.trim_end_matches('/').to_string(),
            error: None,
            models: dedup_models(models),
        }
    }

    fn error(spec: &ProbeSpec, error: ProbeError) -> Self {
        Self {
            kind: spec.kind.to_string(),
            name: spec.name.to_string(),
            base_url: spec.base_url.trim_end_matches('/').to_string(),
            error: Some(error.as_str()),
            models: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProbeCandidate {
    pub kind: String,
    pub name: String,
    pub base_url: String,
    pub model_count: usize,
    pub models: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProbeResult {
    pub kind: String,
    pub name: String,
    pub base_url: String,
    pub reachable: bool,
    pub error: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ProbeResponse {
    pub candidates: Vec<ProbeCandidate>,
    pub results: Vec<ProbeResult>,
}

fn default_probe_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub(crate) async fn probe_with_config(config: &LocalProbeConfig) -> ProbeResponse {
    let client = config
        .client
        .clone()
        .unwrap_or_else(default_probe_client);
    let item_timeout = config.item_timeout;
    let max_response_bytes = config.max_response_bytes;

    let jobs = config.specs.iter().cloned().map(|spec| {
        let client = client.clone();
        async move {
            match tokio::time::timeout(
                item_timeout,
                probe_one(&client, &spec, max_response_bytes),
            )
            .await
            {
                Ok(outcome) => outcome,
                Err(_) => ProbeOutcome::error(&spec, ProbeError::Timeout),
            }
        }
    });

    let outcomes = match tokio::time::timeout(config.total_timeout, join_all(jobs)).await {
        Ok(outcomes) => outcomes,
        Err(_) => config
            .specs
            .iter()
            .map(|spec| ProbeOutcome::error(spec, ProbeError::Timeout))
            .collect(),
    };

    let mut candidates = Vec::new();
    let mut results = Vec::new();
    for outcome in outcomes {
        results.push(ProbeResult {
            kind: outcome.kind.clone(),
            name: outcome.name.clone(),
            base_url: outcome.base_url.clone(),
            reachable: outcome.error.is_none(),
            error: outcome.error,
        });
        if outcome.error.is_some() {
            continue;
        }
        let model_count = outcome.models.len();
        let models = outcome
            .models
            .iter()
            .map(|model| {
                model
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&model.id)
                    .to_string()
            })
            .take(SAMPLE_MODELS)
            .collect();
        candidates.push(ProbeCandidate {
            kind: outcome.kind,
            name: outcome.name,
            base_url: outcome.base_url,
            model_count,
            models,
        });
    }
    ProbeResponse {
        candidates,
        results,
    }
}

async fn probe_one(
    client: &reqwest::Client,
    spec: &ProbeSpec,
    max_response_bytes: usize,
) -> ProbeOutcome {
    let base = spec.base_url.trim_end_matches('/');
    match spec.mode {
        ProbeMode::Ollama => {
            let v1_url = format!("{base}/v1/models");
            let tags_url = format!("{base}/api/tags");
            let (v1, tags) = tokio::join!(
                fetch_openai_models(client, &v1_url, max_response_bytes),
                fetch_ollama_tags(client, &tags_url, max_response_bytes),
            );
            match (v1, tags) {
                (Ok(listing), tags) => {
                    let models = if listing.models.is_empty() {
                        tags.map(|tags| tags.models).unwrap_or_default()
                    } else {
                        listing.models
                    };
                    ProbeOutcome::ok(spec, spec.kind, spec.name, models)
                }
                (Err(_), Ok(tags)) => ProbeOutcome::ok(spec, spec.kind, spec.name, tags.models),
                (Err(error), Err(_)) => ProbeOutcome::error(spec, error),
            }
        }
        _ => match fetch_openai_models(client, &format!("{base}/v1/models"), max_response_bytes)
            .await
        {
            Ok(listing) => {
                let (kind, name) = if spec.mode == ProbeMode::Shared8080 {
                    classify_shared_8080(&listing)
                } else {
                    (spec.kind, spec.name)
                };
                ProbeOutcome::ok(spec, kind, name, listing.models)
            }
            Err(error) => ProbeOutcome::error(spec, error),
        },
    }
}

fn classify_shared_8080(listing: &ModelListing) -> (&'static str, &'static str) {
    let markers = listing.markers.to_ascii_lowercase();
    if markers.contains("localai") {
        ("localai", "LocalAI")
    } else if markers.contains("llama.cpp")
        || markers.contains("llamacpp")
        || markers.contains("llama_cpp")
        || markers.contains("llama-server")
        || markers.contains("llama")
    {
        ("llama-cpp", "llama.cpp")
    } else {
        ("openai-compatible", "OpenAI-compatible local service")
    }
}

async fn fetch_openai_models(
    client: &reqwest::Client,
    url: &str,
    max_response_bytes: usize,
) -> Result<ModelListing, ProbeError> {
    let (payload, header_hints) = fetch_json(client, url, max_response_bytes).await?;
    let models = parse_openai_models(&payload).ok_or(ProbeError::InvalidResponse)?;
    let markers = format!("{} {}", header_hints, collect_owner_markers(&payload));
    Ok(ModelListing { models, markers })
}

async fn fetch_ollama_tags(
    client: &reqwest::Client,
    url: &str,
    max_response_bytes: usize,
) -> Result<ModelListing, ProbeError> {
    let (payload, header_hints) = fetch_json(client, url, max_response_bytes).await?;
    let models = parse_ollama_tags(&payload).ok_or(ProbeError::InvalidResponse)?;
    let markers = format!("{} {}", header_hints, collect_owner_markers(&payload));
    Ok(ModelListing { models, markers })
}

async fn fetch_json(
    client: &reqwest::Client,
    url: &str,
    max_response_bytes: usize,
) -> Result<(Value, String), ProbeError> {
    // No Authorization/API key/cookie header: probes are strictly anonymous.
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(map_reqwest_error)?;
    if !response.status().is_success() {
        return Err(ProbeError::HttpStatus);
    }
    if let Some(length) = response.content_length() {
        if length > max_response_bytes as u64 {
            return Err(ProbeError::InvalidResponse);
        }
    }
    let headers = response.headers().clone();
    let mut hints = String::new();
    for name in [
        reqwest::header::SERVER,
        reqwest::header::HeaderName::from_static("x-powered-by"),
    ] {
        if let Some(value) = headers.get(name).and_then(|value| value.to_str().ok()) {
            hints.push_str(value);
            hints.push(' ');
        }
    }
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(map_reqwest_error)?;
        if bytes.len().saturating_add(chunk.len()) > max_response_bytes {
            return Err(ProbeError::InvalidResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    let payload: Value = serde_json::from_slice(&bytes).map_err(|_| ProbeError::InvalidResponse)?;
    Ok((payload, hints))
}

fn map_reqwest_error(error: reqwest::Error) -> ProbeError {
    if error.is_timeout() {
        ProbeError::Timeout
    } else {
        ProbeError::Unreachable
    }
}

fn parse_openai_models(payload: &Value) -> Option<Vec<ProbeModel>> {
    if let Some(items) = payload.as_array() {
        return Some(items.iter().filter_map(parse_generic_model).collect());
    }
    for key in ["data", "models", "results", "items"] {
        if let Some(items) = payload.get(key).and_then(Value::as_array) {
            return Some(items.iter().filter_map(parse_generic_model).collect());
        }
        if let Some(items) = payload.get(key).and_then(Value::as_object) {
            return Some(items.values().filter_map(parse_generic_model).collect());
        }
    }
    None
}

fn parse_ollama_tags(payload: &Value) -> Option<Vec<ProbeModel>> {
    let items = payload.get("models")?.as_array()?;
    Some(items.iter().filter_map(parse_generic_model).collect())
}

fn parse_generic_model(value: &Value) -> Option<ProbeModel> {
    match value {
        Value::String(id) => {
            let id = id.trim();
            (!id.is_empty()).then(|| ProbeModel {
                id: id.to_string(),
                name: None,
            })
        }
        Value::Object(map) => {
            let raw_id = map
                .get("id")
                .or_else(|| map.get("model"))
                .or_else(|| map.get("name"))
                .and_then(Value::as_str)?
                .trim();
            let id = raw_id.strip_prefix("models/").unwrap_or(raw_id);
            if id.is_empty() {
                return None;
            }
            let name = map
                .get("display_name")
                .or_else(|| map.get("displayName"))
                .or_else(|| map.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty() && *name != id)
                .map(str::to_string);
            Some(ProbeModel {
                id: id.to_string(),
                name,
            })
        }
        _ => None,
    }
}

fn collect_owner_markers(payload: &Value) -> String {
    let mut markers = String::new();
    for key in ["data", "models", "results", "items"] {
        if let Some(items) = payload.get(key).and_then(Value::as_array) {
            for item in items {
                if let Some(owner) = item
                    .get("owned_by")
                    .or_else(|| item.get("ownedBy"))
                    .and_then(Value::as_str)
                {
                    markers.push_str(owner);
                    markers.push(' ');
                }
            }
        } else if let Some(items) = payload.get(key).and_then(Value::as_object) {
            for item in items.values() {
                if let Some(owner) = item
                    .get("owned_by")
                    .or_else(|| item.get("ownedBy"))
                    .and_then(Value::as_str)
                {
                    markers.push_str(owner);
                    markers.push(' ');
                }
            }
        }
    }
    markers
}

fn dedup_models(models: Vec<ProbeModel>) -> Vec<ProbeModel> {
    let mut seen = std::collections::HashSet::new();
    models
        .into_iter()
        .filter(|model| seen.insert(model.id.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use axum::response::IntoResponse;
    use axum::Router;
    use serde_json::json;
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    use crate::llm::LlmState;
    use crate::llm_oauth::OAuthFlowState;
    use crate::stream::StreamHub;

    #[derive(Clone, Default)]
    struct SeenHeaders {
        requests: Arc<Mutex<Vec<(String, String, Vec<(String, String)>)>>>,
    }

    impl SeenHeaders {
        fn record(&self, method: &str, path: &str, headers: &axum::http::HeaderMap) {
            let values = headers
                .iter()
                .filter_map(|(name, value)| {
                    Some((name.as_str().to_string(), value.to_str().ok()?.to_string()))
                })
                .collect();
            self.requests
                .lock()
                .unwrap()
                .push((method.to_string(), path.to_string(), values));
        }
    }

    fn test_server(routes: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, routes).await;
        });
        (format!("http://{}", addr), handle)
    }

    async fn test_pool() -> crate::database::DbPool {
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
        crate::auth::test_access_token("admin-probe", "admin")
    }

    fn user_token() -> String {
        crate::auth::test_access_token("user-probe", "user")
    }

    async fn call_probe(
        app: &Router,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri("/api/llm/local-providers/probe?target=http://127.0.0.1:1");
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

    #[test]
    fn default_presets_are_loopback_and_ports_are_unique() {
        let specs = default_specs();
        let mut ports = BTreeSet::new();
        for spec in &specs {
            let rest = spec
                .base_url
                .strip_prefix("http://127.0.0.1:")
                .expect("only loopback presets");
            ports.insert(rest.parse::<u16>().unwrap());
        }
        assert_eq!(ports.len(), specs.len(), "shared ports are deduped");
        for port in [11434, 1234, 8080, 8000, 30000] {
            assert!(ports.contains(&port), "missing preset port {port}");
        }
    }

    #[tokio::test]
    async fn probe_parses_ollama_models_and_sends_no_credentials() {
        let seen = SeenHeaders::default();
        let handler_seen_v1 = seen.clone();
        let handler_seen_tags = seen.clone();
        let router = Router::new()
            .route(
                "/v1/models",
                axum::routing::get(move |headers: axum::http::HeaderMap| {
                    let seen = handler_seen_v1.clone();
                    async move {
                        seen.record("GET", "/v1/models", &headers);
                        axum::Json(json!({
                            "object": "list",
                            "data": [
                                {"id": "llama3.2:latest", "display_name": "Llama 3.2"},
                                {"id": "qwen2.5:7b"},
                                {"id": "qwen2.5:7b"}
                            ]
                        }))
                    }
                }),
            )
            .route(
                "/api/tags",
                axum::routing::get(move |headers: axum::http::HeaderMap| {
                    let seen = handler_seen_tags.clone();
                    async move {
                        seen.record("GET", "/api/tags", &headers);
                        axum::Json(json!({
                            "models": [{"name": "llama3.2:latest"}]
                        }))
                    }
                }),
            );
        let (base, handle) = test_server(router);
        let config = LocalProbeConfig::default_config()
            .with_specs(vec![ProbeSpec::fixed(
                "ollama",
                "Ollama",
                &base,
                ProbeMode::Ollama,
            )])
            .with_timeouts(Duration::from_millis(500), Duration::from_secs(1));
        let response = probe_with_config(&config).await;
        assert_eq!(response.candidates.len(), 1);
        let candidate = &response.candidates[0];
        assert_eq!(candidate.kind, "ollama");
        assert_eq!(candidate.model_count, 2);
        assert_eq!(candidate.models, vec!["Llama 3.2", "qwen2.5:7b"]);
        assert_eq!(response.results[0].base_url, base);
        assert!(response.results[0].reachable);

        let requests = seen.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for (method, _, headers) in requests.iter() {
            assert_eq!(method, "GET");
            for (name, _) in headers {
                let lower = name.to_ascii_lowercase();
                assert_ne!(lower, "authorization");
                assert_ne!(lower, "cookie");
                assert_ne!(lower, "x-api-key");
            }
        }
        handle.abort();
    }

    #[tokio::test]
    async fn shared_8080_identifies_by_response() {
        let llama = Router::new().route(
            "/v1/models",
            axum::routing::get(|| async {
                let mut response =
                    axum::Json(json!({"data": [{"id": "model-a"}]})).into_response();
                response
                    .headers_mut()
                    .insert("server", "llama.cpp".parse().unwrap());
                response
            }),
        );
        let generic = Router::new().route(
            "/v1/models",
            axum::routing::get(|| async {
                axum::Json(json!({"data": [{"id": "model-b"}]}))
            }),
        );
        let localai = Router::new().route(
            "/v1/models",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "data": [{"id": "model-c", "owned_by": "localai"}]
                }))
            }),
        );
        let (llama_base, llama_handle) = test_server(llama);
        let (generic_base, generic_handle) = test_server(generic);
        let (localai_base, localai_handle) = test_server(localai);

        let cases = [
            (llama_base, "llama-cpp", "llama.cpp"),
            (
                generic_base,
                "openai-compatible",
                "OpenAI-compatible local service",
            ),
            (localai_base, "localai", "LocalAI"),
        ];
        for (base, kind, name) in cases {
            let config = LocalProbeConfig::default_config()
                .with_specs(vec![ProbeSpec::fixed(
                    "openai-compatible",
                    "OpenAI-compatible local service",
                    &base,
                    ProbeMode::Shared8080,
                )])
                .with_timeouts(Duration::from_millis(500), Duration::from_secs(1));
            let response = probe_with_config(&config).await;
            assert_eq!(response.candidates.len(), 1);
            assert_eq!(response.candidates[0].kind, kind);
            assert_eq!(response.candidates[0].name, name);
        }
        llama_handle.abort();
        generic_handle.abort();
        localai_handle.abort();
    }

    #[tokio::test]
    async fn invalid_response_yields_no_candidate() {
        let invalid = Router::new().route(
            "/v1/models",
            axum::routing::get(|| async { "<html>not json</html>" }),
        );
        let (base, handle) = test_server(invalid);
        let config = LocalProbeConfig::default_config()
            .with_specs(vec![ProbeSpec::fixed(
                "vllm",
                "vLLM",
                &base,
                ProbeMode::Fixed,
            )])
            .with_timeouts(Duration::from_millis(500), Duration::from_secs(1));
        let response = probe_with_config(&config).await;
        assert!(response.candidates.is_empty());
        assert_eq!(response.results.len(), 1);
        assert!(!response.results[0].reachable);
        assert_eq!(response.results[0].error, Some("invalid_response"));
        handle.abort();
    }

    #[tokio::test]
    async fn probe_timeout_and_oversize_are_bounded() {
        let slow = Router::new().route(
            "/v1/models",
            axum::routing::get(|| async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                axum::Json(json!({"data": [{"id": "late-model"}]}))
            }),
        );
        let (slow_base, slow_handle) = test_server(slow);
        let config = LocalProbeConfig::default_config()
            .with_specs(vec![ProbeSpec::fixed(
                "lm-studio",
                "LM Studio",
                &slow_base,
                ProbeMode::Fixed,
            )])
            .with_timeouts(Duration::from_millis(80), Duration::from_millis(200));
        let started = Instant::now();
        let response = probe_with_config(&config).await;
        assert!(started.elapsed() < Duration::from_millis(450));
        assert!(response.candidates.is_empty());
        assert_eq!(response.results[0].error, Some("timeout"));

        let large = Router::new().route(
            "/v1/models",
            axum::routing::get(|| async {
                axum::Json(json!({"data": [{"id": "x".repeat(512)}]}))
            }),
        );
        let (large_base, large_handle) = test_server(large);
        let config = LocalProbeConfig::default_config()
            .with_specs(vec![ProbeSpec::fixed(
                "sglang",
                "SGLang",
                &large_base,
                ProbeMode::Fixed,
            )])
            .with_max_response_bytes(128)
            .with_timeouts(Duration::from_millis(500), Duration::from_secs(1));
        let response = probe_with_config(&config).await;
        assert!(response.candidates.is_empty());
        assert_eq!(response.results[0].error, Some("invalid_response"));
        slow_handle.abort();
        large_handle.abort();
    }

    #[tokio::test]
    async fn route_requires_admin_ignores_target_override_and_does_not_write_db() {
        let pool = test_pool().await;
        let seen = SeenHeaders::default();
        let handler_seen = seen.clone();
        let router = Router::new().route(
            "/v1/models",
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                let seen = handler_seen.clone();
                async move {
                    seen.record("GET", "/v1/models", &headers);
                    axum::Json(json!({"data": [{"id": "local-model"}]}))
                }
            }),
        );
        let (base, handle) = test_server(router);
        let config = LocalProbeConfig::default_config()
            .with_specs(vec![ProbeSpec::fixed(
                "vllm",
                "vLLM",
                &base,
                ProbeMode::Fixed,
            )])
            .with_timeouts(Duration::from_millis(500), Duration::from_secs(1));
        let state = LlmState::new(
            pool.clone(),
            Arc::new(OAuthFlowState::new(pool.clone(), Arc::new(StreamHub::new()))),
        )
        .with_local_probe_config(config);
        let app = Router::new().nest("/api/llm", crate::llm::router().with_state(state));

        let (status, _) = call_probe(&app, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call_probe(&app, Some(&user_token()), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM llm_providers")
            .fetch_one(&pool)
            .await
            .unwrap();
        let (status, body) = call_probe(
            &app,
            Some(&admin_token()),
            Some(json!({
                "target": "http://127.0.0.1:1",
                "baseUrl": "http://127.0.0.1:2",
                "url": "http://127.0.0.1:3"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["candidates"][0]["kind"], "vllm");
        assert_eq!(body["candidates"][0]["baseUrl"], base);
        assert_eq!(body["candidates"][0]["modelCount"], 1);
        assert_eq!(body["candidates"][0]["models"][0], "local-model");
        assert_eq!(body["results"][0]["reachable"], true);
        let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM llm_providers")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(before, after, "probe must not write to the database");
        let requests = seen.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].1, "/v1/models");
        handle.abort();
    }
}
