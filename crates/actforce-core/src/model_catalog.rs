//! Offline model catalog bundled with the desktop app.
//!
//! The JSON asset is generated from pi-star's pi-ai catalog by
//! `scripts/generate-model-catalog.mjs`, keeping only providers/models that use
//! one of the API protocols ActForce implements. It powers provider presets,
//! catalog search and the "Auto-fill from catalog" button without any network
//! access.

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogCost {
    pub input: f64,
    pub output: f64,
    #[serde(rename = "cacheRead", alias = "cache_read")]
    pub cache_read: f64,
    #[serde(rename = "cacheWrite", alias = "cache_write")]
    pub cache_write: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogModel {
    pub model_id: String,
    pub name: String,
    pub api: String,
    pub base_url: String,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<CatalogCost>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_tiers: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level_map: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compat: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogProvider {
    pub id: String,
    pub name: String,
    pub api: String,
    pub base_url: String,
    pub models: Vec<CatalogModel>,
}

#[derive(Debug, Deserialize)]
struct CatalogFile {
    providers: Vec<CatalogProvider>,
}

static CATALOG: Lazy<CatalogFile> = Lazy::new(|| {
    serde_json::from_str::<CatalogFile>(include_str!("../assets/model-catalog.json"))
        .expect("bundled model catalog must be valid JSON")
});

pub fn providers() -> &'static [CatalogProvider] {
    &CATALOG.providers
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogSearchHit {
    pub key: String,
    pub provider_id: String,
    pub provider_name: String,
    #[serde(flatten)]
    pub model: CatalogModel,
}

fn normalize(value: &str) -> String {
    value
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect()
}

fn hostname(value: &str) -> Option<String> {
    let rest = value.trim().split("://").nth(1)?;
    let host = rest.split('/').next()?.split(':').next()?;
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn host_matches(actual: &str, expected: &str) -> bool {
    actual == expected || actual.ends_with(&format!(".{expected}"))
}

fn score_hit(hit: &CatalogSearchHit, query: &str, provider_hint: &str, base_url: &str) -> Option<f64> {
    let q = query.trim().to_ascii_lowercase();
    let id = hit.model.model_id.to_ascii_lowercase();
    let name = hit.model.name.to_ascii_lowercase();
    let provider_id = hit.provider_id.to_ascii_lowercase();
    let provider_name = hit.provider_name.to_ascii_lowercase();
    let full_id = format!("{provider_id}/{id}");

    let mut rank = if q.is_empty() {
        10.0
    } else if id == q || full_id == q {
        0.0
    } else if name == q {
        1.0
    } else if id.starts_with(&q) || name.starts_with(&q) {
        2.0
    } else if full_id.starts_with(&q) || provider_id == q || provider_name == q {
        3.0
    } else if id.contains(&q) || name.contains(&q) {
        4.0
    } else if full_id.contains(&q) || provider_name.contains(&q) {
        5.0
    } else {
        return None;
    };

    let normalized_provider = normalize(provider_hint);
    if !normalized_provider.is_empty()
        && (normalize(&hit.provider_id) == normalized_provider
            || normalize(&hit.provider_name) == normalized_provider)
    {
        rank -= 0.5;
    }

    if !base_url.trim().is_empty() {
        if let Some(actual_host) = hostname(base_url) {
            if let Some(catalog_host) = hostname(&hit.model.base_url) {
                if host_matches(&actual_host, &catalog_host) {
                    rank -= 0.25;
                }
            }
        }
    }
    Some(rank)
}

pub fn search(query: &str, provider: Option<&str>, base_url: &str, limit: usize) -> Vec<CatalogSearchHit> {
    let provider_hint = provider.unwrap_or("");
    let provider_filter = provider.map(normalize).filter(|value| !value.is_empty());
    let limit = limit.clamp(1, 1000);
    let mut scored: Vec<(f64, CatalogSearchHit)> = Vec::new();
    for catalog_provider in providers() {
        if let Some(filter) = &provider_filter {
            if normalize(&catalog_provider.id) != *filter
                && normalize(&catalog_provider.name) != *filter
            {
                continue;
            }
        }
        for model in &catalog_provider.models {
            let hit = CatalogSearchHit {
                key: format!("{}/{}", catalog_provider.id, model.model_id),
                provider_id: catalog_provider.id.clone(),
                provider_name: catalog_provider.name.clone(),
                model: model.clone(),
            };
            if let Some(rank) = score_hit(&hit, query, provider_hint, base_url) {
                scored.push((rank, hit));
            }
        }
    }
    scored.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.provider_name.to_lowercase().cmp(&b.1.provider_name.to_lowercase()))
            .then_with(|| a.1.model.name.to_lowercase().cmp(&b.1.model.name.to_lowercase()))
            .then_with(|| a.1.model.model_id.cmp(&b.1.model.model_id))
    });
    scored.into_iter().take(limit).map(|(_, hit)| hit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_catalog_is_large_and_uses_supported_apis() {
        let providers = providers();
        assert!(providers.len() >= 30, "only {} providers", providers.len());
        let models: usize = providers.iter().map(|provider| provider.models.len()).sum();
        assert!(models >= 1000, "only {models} models");
        for provider in providers {
            assert!(!provider.models.is_empty());
            for model in &provider.models {
                assert!(!model.model_id.is_empty());
                assert!(matches!(
                    model.api.as_str(),
                    "openai-completions" | "openai-responses" | "anthropic-messages"
                ));
                assert!(model.base_url.starts_with("http://") || model.base_url.starts_with("https://"));
            }
        }
    }

    #[test]
    fn search_ranks_exact_matches_first() {
        let hits = search("deepseek-flash", Some("deepseek"), "", 10);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].provider_id, "deepseek");
        assert_eq!(hits[0].model.model_id, "deepseek-flash");
    }
}
