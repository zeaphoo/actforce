//! Model + provider construction from ActForce's LLM environment.
//!
//! ActForce talks to an OpenAI-compatible `/v1/chat/completions` endpoint
//! (local llama-server or any remote gateway), configured through the same
//! `LLM_*` / `INFERENCE_*` variables the in-house engine uses. QuickPI must not
//! read pi's `models.json`, so the adapter builds exactly one model + provider
//! at runtime.

use std::sync::Arc;

use quickpi_ai::model::Model;
use quickpi_ai::provider::Provider;
use quickpi_ai::providers::openai_completions::OpenAiCompletionsProvider;
use quickpi_ai::types::Api;

use crate::paths::AgentPaths;

/// Provider id reported in events; also the key the harness uses to resolve
/// which provider serves the model.
pub const PROVIDER_ID: &str = "actforce";

#[derive(Debug, Clone)]
pub struct ModelConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub context_window: u64,
    pub max_tokens: u64,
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

        let default_base = if auto_start {
            format!("http://{inference_host}:{inference_port}/v1")
        } else {
            format!("http://{inference_host}:{inference_port}/v1")
        };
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
            model,
            context_window,
            // Leave headroom for the completion inside the context window.
            max_tokens: (context_window / 4).max(1024),
        }
    }

    fn build_model(&self) -> Model {
        let mut model = Model::new(
            self.model.clone(),
            self.model.clone(),
            Api::OpenaiCompletions,
            PROVIDER_ID,
            self.base_url.clone(),
        );
        model.context_window = self.context_window;
        model.max_tokens = self.max_tokens;
        model
    }

    /// Model + provider pair for `AgentHarnessOptions`.
    pub fn build(&self) -> anyhow::Result<(Model, Vec<Arc<dyn Provider>>)> {
        let model = self.build_model();
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(600))
            .build()?;
        let provider: Arc<dyn Provider> = match self.api_key.clone() {
            Some(key) => Arc::new(OpenAiCompletionsProvider::with_models_without_env_api_key(
                PROVIDER_ID,
                Some(key),
                http,
                vec![model.clone()],
            )),
            // Local llama-server and most gateways accept anonymous requests.
            None => Arc::new(OpenAiCompletionsProvider::with_models_without_auth(
                PROVIDER_ID,
                http,
                vec![model.clone()],
            )),
        };
        Ok((model, vec![provider]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_single_openai_compatible_provider() {
        let config = ModelConfig {
            base_url: "http://127.0.0.1:8080/v1".into(),
            api_key: None,
            model: "qwen3".into(),
            context_window: 32768,
            max_tokens: 8192,
        };
        let (model, providers) = config.build().unwrap();
        assert_eq!(model.id, "qwen3");
        assert_eq!(model.api, Api::OpenaiCompletions);
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].id(), PROVIDER_ID);
    }
}
