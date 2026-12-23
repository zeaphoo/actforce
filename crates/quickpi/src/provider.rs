//! Model + provider construction from ActForce's resolved LLM configuration.
//!
//! A conversation resolves exactly one model (online provider row or the
//! legacy `LLM_*` environment fallback). This adapter turns that resolved
//! configuration into a QuickPI model plus the provider implementation for the
//! model's wire protocol.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use quickpi_ai::model::Model;
use quickpi_ai::provider::Provider;
use quickpi_ai::providers::anthropic::AnthropicProvider;
use quickpi_ai::providers::openai_completions::OpenAiCompletionsProvider;
use quickpi_ai::providers::openai_responses::OpenAiResponsesProvider;
use quickpi_ai::types::{Api, InputModality, ThinkingLevelMap};

use crate::paths::AgentPaths;

/// Internal provider id. One conversation loads one provider, so a stable id is
/// enough and keeps hydrated history messages aligned.
pub const PROVIDER_ID: &str = "actforce";
pub const ANTHROPIC_PROVIDER_ID: &str = "anthropic";

#[derive(Debug, Clone)]
pub struct ModelConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub name: String,
    pub api: String,
    pub context_window: u64,
    pub max_tokens: u64,
    pub reasoning: bool,
    pub input: Vec<String>,
    pub headers: BTreeMap<String, String>,
    pub compat: Option<serde_json::Value>,
    pub thinking_level_map: Option<serde_json::Value>,
    /// OAuth request shape (Claude Code identity for Anthropic, ChatGPT
    /// sign-in parameters for OpenAI Responses).
    pub is_oauth: bool,
    /// Auth adapter/provider identity (for example `github-copilot` dynamic
    /// request headers). `None` for legacy env/local configs.
    pub auth_provider: Option<String>,
    /// Extra per-provider OAuth request parameters (empty for current
    /// adapters; carried so new adapters do not require another plumbing
    /// change).
    pub auth_params: BTreeMap<String, String>,
}

impl ModelConfig {
    pub fn from_env(agent: &AgentPaths) -> Self {
        let auto_start = std::env::var("INFERENCE_AUTO_START")
            .map(|value| value.to_ascii_lowercase() == "true")
            .unwrap_or(false);
        let inference_host = std::env::var("INFERENCE_HOST").unwrap_or_else(|_| "127.0.0.1".into());
        let inference_port = std::env::var("INFERENCE_PORT")
            .ok()
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(8080);

        let default_base = format!("http://{inference_host}:{inference_port}/v1");
        let base_url = std::env::var("LLM_BASE_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(default_base);

        let model = std::env::var(if auto_start {
            "INFERENCE_MODEL_NAME"
        } else {
            "LLM_MODEL"
        })
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "default".to_string());

        let context_window = std::env::var("LLM_MAX_SEQ_LEN")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(32768);

        let api_key = std::env::var("LLM_API_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty());

        let _ = agent;
        Self {
            base_url,
            api_key,
            name: model.clone(),
            model,
            api: "openai-completions".to_string(),
            context_window,
            // Leave headroom for the completion inside the context window.
            max_tokens: (context_window / 4).max(1024),
            reasoning: false,
            input: vec!["text".to_string()],
            headers: BTreeMap::new(),
            compat: None,
            thinking_level_map: None,
            is_oauth: false,
            auth_provider: None,
            auth_params: BTreeMap::new(),
        }
    }

    fn parsed_api(&self) -> Result<Api> {
        match self.api.trim() {
            "" | "openai-completions" => Ok(Api::OpenaiCompletions),
            "openai-responses" => Ok(Api::OpenaiResponses),
            "anthropic-messages" => Ok(Api::AnthropicMessages),
            other => bail!("unsupported api: {other}"),
        }
    }

    fn provider_id(&self, api: &Api) -> &'static str {
        match api {
            Api::AnthropicMessages => ANTHROPIC_PROVIDER_ID,
            _ => PROVIDER_ID,
        }
    }

    fn build_model(&self) -> Result<(Model, String)> {
        let api = self.parsed_api()?;
        let provider_id = self.provider_id(&api);
        let mut model = Model::new(
            self.model.clone(),
            self.name.clone(),
            api.clone(),
            provider_id,
            self.base_url.clone(),
        );
        model.context_window = self.context_window;
        model.max_tokens = self.max_tokens;
        model.reasoning = self.reasoning;
        model.input = self
            .input
            .iter()
            .filter_map(|value| match value.to_ascii_lowercase().as_str() {
                "text" => Some(InputModality::Text),
                "image" => Some(InputModality::Image),
                _ => None,
            })
            .collect();
        if model.input.is_empty() {
            model.input.push(InputModality::Text);
        }
        if !self.headers.is_empty() {
            model.headers = Some(self.headers.clone());
        }
        if let Some(value) = self.compat.as_ref() {
            model.compat = parse_compat(&api, value);
        }
        if let Some(value) = self.thinking_level_map.as_ref() {
            if let Ok(map) = serde_json::from_value::<ThinkingLevelMap>(value.clone()) {
                model.thinking_level_map = Some(map);
            }
        }
        Ok((model, provider_id.to_string()))
    }

    /// Model + provider pair for `AgentHarnessOptions`.
    pub fn build(&self) -> Result<(Model, Vec<Arc<dyn Provider>>)> {
        let (model, provider_id) = self.build_model()?;
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(600))
            .build()?;
        let has_header_auth = has_header_auth(&self.headers);
        if self.is_oauth && self.api_key.is_none() && !has_header_auth {
            return Err(anyhow!(
                "provider {} requires an authorization header for OAuth",
                provider_id
            ));
        }
        let auth_provider = self.auth_provider.clone();
        let provider: Arc<dyn Provider> = match model.api {
            Api::OpenaiResponses => {
                if self.api_key.is_none() && !has_header_auth {
                    return Err(anyhow!("provider {} requires an API key", provider_id));
                }
                let mut provider = OpenAiResponsesProvider::with_models_without_env_api_key(
                    provider_id,
                    self.api_key.clone(),
                    http,
                    vec![model.clone()],
                )
                .with_oauth(self.is_oauth);
                if let Some(provider_name) = auth_provider {
                    provider = provider.with_auth_provider(provider_name);
                }
                Arc::new(provider)
            }
            Api::AnthropicMessages => {
                if self.api_key.is_none() && !has_header_auth {
                    return Err(anyhow!("provider {} requires an API key", provider_id));
                }
                let mut provider = AnthropicProvider::with_models_without_env_api_key(
                    self.api_key.clone(),
                    http,
                    vec![model.clone()],
                )
                .with_oauth(self.is_oauth);
                if let Some(provider_name) = auth_provider {
                    provider = provider.with_auth_provider(provider_name);
                }
                Arc::new(provider)
            }
            _ => {
                if self.api_key.is_some() || self.is_oauth || has_header_auth {
                    let mut provider = OpenAiCompletionsProvider::with_models_without_env_api_key(
                        provider_id,
                        self.api_key.clone(),
                        http,
                        vec![model.clone()],
                    )
                    .with_oauth(self.is_oauth);
                    if let Some(provider_name) = auth_provider {
                        provider = provider.with_auth_provider(provider_name);
                    }
                    Arc::new(provider)
                } else {
                    // Local llama-server and most gateways accept anonymous requests.
                    let mut provider = OpenAiCompletionsProvider::with_models_without_auth(
                        provider_id,
                        http,
                        vec![model.clone()],
                    )
                    .with_oauth(self.is_oauth);
                    if let Some(provider_name) = auth_provider {
                        provider = provider.with_auth_provider(provider_name);
                    }
                    Arc::new(provider)
                }
            }
        };
        Ok((model, vec![provider]))
    }
}

fn has_header_auth(headers: &BTreeMap<String, String>) -> bool {
    headers.keys().any(|name| {
        let lower = name.to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "authorization" | "x-api-key" | "cf-aig-authorization"
        )
    })
}

fn parse_compat(api: &Api, value: &serde_json::Value) -> Option<quickpi_ai::model::StreamingProtocolCompat> {
    use quickpi_ai::model::{
        AnthropicMessagesCompat, OpenaiCompletionsCompat, OpenaiResponsesCompat,
        StreamingProtocolCompat,
    };
    match api {
        Api::AnthropicMessages => serde_json::from_value::<AnthropicMessagesCompat>(value.clone())
            .ok()
            .map(StreamingProtocolCompat::AnthropicMessages),
        Api::OpenaiResponses => serde_json::from_value::<OpenaiResponsesCompat>(value.clone())
            .ok()
            .map(StreamingProtocolCompat::OpenaiResponses),
        Api::OpenaiCompletions => serde_json::from_value::<OpenaiCompletionsCompat>(value.clone())
            .ok()
            .map(StreamingProtocolCompat::OpenaiCompletions),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(api: &str) -> ModelConfig {
        ModelConfig {
            base_url: "http://127.0.0.1:8080/v1".into(),
            api_key: Some("test-key".into()),
            model: "qwen3".into(),
            name: "Qwen 3".into(),
            api: api.into(),
            context_window: 32768,
            max_tokens: 8192,
            reasoning: true,
            input: vec!["text".into(), "image".into()],
            headers: BTreeMap::new(),
            compat: None,
            thinking_level_map: None,
            is_oauth: false,
            auth_provider: None,
            auth_params: BTreeMap::new(),
        }
    }

    #[test]
    fn builds_openai_compatible_provider() {
        let (model, providers) = config("openai-completions").build().unwrap();
        assert_eq!(model.id, "qwen3");
        assert_eq!(model.name, "Qwen 3");
        assert_eq!(model.api, Api::OpenaiCompletions);
        assert!(model.reasoning);
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].id(), PROVIDER_ID);
    }

    #[test]
    fn builds_anthropic_provider() {
        let (model, providers) = config("anthropic-messages").build().unwrap();
        assert_eq!(model.api, Api::AnthropicMessages);
        assert_eq!(model.provider, ANTHROPIC_PROVIDER_ID);
        assert_eq!(providers[0].id(), ANTHROPIC_PROVIDER_ID);
    }

    #[test]
    fn rejects_unknown_api() {
        assert!(config("google-generative-ai").build().is_err());
    }

    #[test]
    fn builds_oauth_header_authenticated_providers_without_api_key() {
        for api in ["anthropic-messages", "openai-responses", "openai-completions"] {
            let mut cfg = config(api);
            cfg.api_key = None;
            cfg.is_oauth = true;
            cfg.auth_provider = Some("github-copilot".into());
            cfg.headers.insert(
                "Authorization".into(),
                "Bearer oauth-token-secret".into(),
            );
            let (model, providers) = cfg.build().unwrap();
            assert_eq!(providers.len(), 1);
            assert_eq!(
                model
                    .headers
                    .as_ref()
                    .and_then(|headers| headers.get("Authorization"))
                    .map(String::as_str),
                Some("Bearer oauth-token-secret")
            );
        }
    }

    #[test]
    fn rejects_headerless_anthropic_and_responses_without_api_key() {
        for api in ["anthropic-messages", "openai-responses"] {
            let mut cfg = config(api);
            cfg.api_key = None;
            assert!(cfg.build().is_err(), "{api} requires auth");
        }
    }
}
