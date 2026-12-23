//! Provider model-list refresh orchestration, live metadata merge and
//! in-memory model snapshot cache.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use once_cell::sync::Lazy;
use serde_json::{json, Value};

use crate::database::{gen_prefix_random_id, DbPool};
use crate::llm::{
    find_catalog_provider, get_provider_row, now_ms,
    parse_model_list_or_error, provider_refresh_ttl_ms, read_provider_refresh_state,
    record_provider_refresh_failure, record_provider_refresh_success,
    resolve_provider_discovery_auth, sanitize_error_message, DiscoveredModel, LlmModelRow,
    LlmProviderRow, ProviderView, ProviderRefreshState, SUPPORTED_APIS,
};

const MAX_REFRESH_CONCURRENCY: usize = 2;

// ---------------------------------------------------------------------------
// Snapshot cache
// ---------------------------------------------------------------------------

struct SnapshotCache {
    providers: HashMap<(usize, u64, bool), Vec<ProviderView>>,
    catalog: HashMap<(usize, u64), crate::llm::CatalogResponse>,
    pool_revisions: HashMap<usize, u64>,
    pool_handles: HashMap<usize, Arc<sqlx::sqlite::SqliteConnectOptions>>,
}

static SNAPSHOT_CACHE: Lazy<Mutex<SnapshotCache>> = Lazy::new(|| {
    Mutex::new(SnapshotCache {
        providers: HashMap::new(),
        catalog: HashMap::new(),
        pool_revisions: HashMap::new(),
        pool_handles: HashMap::new(),
    })
});

#[cfg(test)]
static CACHE_HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
static CACHE_MISSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn cache_lock() -> std::sync::MutexGuard<'static, SnapshotCache> {
    SNAPSHOT_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Identity of a SQLite pool. `Pool::connect_options` returns a clone of the
/// pool's shared `Arc<SqliteConnectOptions>`; its allocation address is stable
/// across pool clones and distinct per pool instance, which keeps parallel
/// in-memory test pools from sharing snapshots.
fn pool_options(pool: &DbPool) -> (usize, Arc<sqlx::sqlite::SqliteConnectOptions>) {
    let options = pool.connect_options();
    (Arc::as_ptr(&options) as usize, options)
}

pub(crate) fn pool_cache_identity(pool: &DbPool) -> usize {
    pool_options(pool).0
}

/// Per-pool cache revision. Writes to one database pool invalidate only that
/// pool's snapshots; `invalidate_llm_cache()` remains the global escape hatch.
pub(crate) fn pool_cache_revision(pool: &DbPool) -> u64 {
    let id = pool_cache_identity(pool);
    cache_lock().pool_revisions.get(&id).copied().unwrap_or(0)
}

pub(crate) fn cache_get_providers(
    pool: &DbPool,
    revision: u64,
    include_disabled: bool,
) -> Option<Vec<ProviderView>> {
    let key = (pool_cache_identity(pool), revision, include_disabled);
    let hit = cache_lock().providers.get(&key).cloned();
    #[cfg(test)]
    {
        if hit.is_some() {
            CACHE_HITS.fetch_add(1, Ordering::SeqCst);
        } else {
            CACHE_MISSES.fetch_add(1, Ordering::SeqCst);
        }
    }
    hit
}

pub(crate) fn cache_put_providers(
    pool: &DbPool,
    revision: u64,
    include_disabled: bool,
    providers: &[ProviderView],
) {
    let (id, options) = pool_options(pool);
    let mut cache = cache_lock();
    // Keeping the options Arc alive prevents pointer reuse while cached
    // entries for this pool still exist.
    cache.pool_handles.insert(id, options);
    cache
        .providers
        .insert((id, revision, include_disabled), providers.to_vec());
}

pub(crate) fn cache_get_catalog(pool: &DbPool, revision: u64) -> Option<crate::llm::CatalogResponse> {
    let key = (pool_cache_identity(pool), revision);
    let hit = cache_lock().catalog.get(&key).cloned();
    #[cfg(test)]
    {
        if hit.is_some() {
            CACHE_HITS.fetch_add(1, Ordering::SeqCst);
        } else {
            CACHE_MISSES.fetch_add(1, Ordering::SeqCst);
        }
    }
    hit
}

pub(crate) fn cache_put_catalog(
    pool: &DbPool,
    revision: u64,
    response: &crate::llm::CatalogResponse,
) {
    let (id, options) = pool_options(pool);
    let mut cache = cache_lock();
    cache.pool_handles.insert(id, options);
    cache.catalog.insert((id, revision), response.clone());
}

pub fn invalidate_snapshot_cache() {
    let mut cache = cache_lock();
    cache.providers.clear();
    cache.catalog.clear();
    for revision in cache.pool_revisions.values_mut() {
        *revision = revision.wrapping_add(1);
    }
    cache.pool_handles.clear();
}

pub fn invalidate_snapshot_cache_for_pool(pool: &DbPool) {
    let id = pool_cache_identity(pool);
    let mut cache = cache_lock();
    let revision = cache.pool_revisions.entry(id).or_insert(0);
    *revision = revision.wrapping_add(1);
    cache.providers.retain(|key, _| key.0 != id);
    cache.catalog.retain(|key, _| key.0 != id);
    cache.pool_handles.remove(&id);
}

#[cfg(test)]
pub(crate) fn cache_test_stats() -> (u64, u64) {
    (
        CACHE_HITS.load(Ordering::SeqCst),
        CACHE_MISSES.load(Ordering::SeqCst),
    )
}

#[cfg(test)]
pub(crate) fn cache_has_providers(pool: &DbPool, include_disabled: bool) -> bool {
    let key = (
        pool_cache_identity(pool),
        pool_cache_revision(pool),
        include_disabled,
    );
    cache_lock().providers.contains_key(&key)
}

// ---------------------------------------------------------------------------
// Freshness and backoff decisions
// ---------------------------------------------------------------------------

/// Whether a provider is due for an opportunity (stale) refresh. Respects both
/// the provider-type TTL and failure backoff.
pub fn provider_refresh_due(
    state: Option<&ProviderRefreshState>,
    provider_id: &str,
    base_url: &str,
    at_ms: i64,
) -> bool {
    provider_refresh_skip_reason(state, provider_id, base_url, at_ms).is_none()
}

fn provider_refresh_skip_reason(
    state: Option<&ProviderRefreshState>,
    provider_id: &str,
    base_url: &str,
    at_ms: i64,
) -> Option<&'static str> {
    let state = state?;
    if let Some(backoff_until) = state.backoff_until {
        if backoff_until > at_ms {
            return Some("backoff");
        }
    }
    if let Some(last_success_at) = state.last_success_at {
        let ttl = provider_refresh_ttl_ms(provider_id, base_url);
        if at_ms.saturating_sub(last_success_at) < ttl {
            return Some("fresh");
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Per-provider single-flight
// ---------------------------------------------------------------------------

struct FlightState {
    active: bool,
    completed: bool,
    result: Option<Value>,
}

struct FlightSlot {
    state: Mutex<FlightState>,
    notify: tokio::sync::Notify,
}

impl FlightSlot {
    fn new() -> Self {
        Self {
            state: Mutex::new(FlightState {
                active: false,
                completed: false,
                result: None,
            }),
            notify: tokio::sync::Notify::new(),
        }
    }
}

static FLIGHT_SLOTS: Lazy<Mutex<HashMap<(usize, String), Arc<FlightSlot>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn flight_slot(pool: &DbPool, provider_id: &str) -> Arc<FlightSlot> {
    let key = (pool_cache_identity(pool), provider_id.to_string());
    let mut slots = FLIGHT_SLOTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    slots
        .entry(key)
        .or_insert_with(|| Arc::new(FlightSlot::new()))
        .clone()
}

struct FlightGuard {
    slot: Arc<FlightSlot>,
    finished: bool,
}

impl Drop for FlightGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        {
            let mut state = self
                .slot
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.active = false;
            state.completed = false;
            state.result = None;
        }
        self.slot.notify.notify_waiters();
    }
}

async fn refresh_provider_single_flight<F, Fut>(
    slot: Arc<FlightSlot>,
    run: F,
) -> Value
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Value>,
{
    loop {
        let notified = slot.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let leader = {
            let mut state = slot
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.active {
                false
            } else {
                state.active = true;
                state.completed = false;
                state.result = None;
                true
            }
        };
        if leader {
            let mut guard = FlightGuard {
                slot: slot.clone(),
                finished: false,
            };
            let result = run().await;
            {
                let mut state = slot
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.active = false;
                state.completed = true;
                state.result = Some(result.clone());
                guard.finished = true;
            }
            slot.notify.notify_waiters();
            return result;
        }
        notified.await;
        {
            let state = slot
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !state.active && state.completed {
                if let Some(result) = state.result.clone() {
                    return result;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Provider availability helpers
// ---------------------------------------------------------------------------

fn endpoint_unavailable(provider: &LlmProviderRow) -> Option<String> {
    if provider.base_url.trim().is_empty() {
        return Some("provider has no base URL".to_string());
    }
    if !SUPPORTED_APIS.contains(&provider.api.as_str()) {
        return Some("provider does not support model listing".to_string());
    }
    if crate::llm::normalize_base_url_strict(&provider.base_url).is_err() {
        return Some("provider base URL is invalid".to_string());
    }
    None
}

async fn resolve_refresh_auth(
    pool: &DbPool,
    provider: &LlmProviderRow,
) -> Result<Vec<String>, String> {
    match provider.auth_type.as_str() {
        crate::llm::AUTH_TYPE_NONE => Ok(Vec::new()),
        crate::llm::AUTH_TYPE_API_KEY => {
            let has_key = provider
                .api_key
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty());
            if !has_key {
                return Err("API key is required to refresh models".to_string());
            }
            match resolve_provider_discovery_auth(pool, provider).await {
                Ok((_token, secrets)) => Ok(secrets),
                Err((message, _)) => Err(message),
            }
        }
        crate::llm::AUTH_TYPE_OAUTH => match resolve_provider_discovery_auth(pool, provider).await {
            Ok((_token, secrets)) => Ok(secrets),
            Err((message, _)) => Err(message),
        },
        _ => Err("provider authentication is not configured".to_string()),
    }
}

fn effective_ttl_provider_id(provider: &LlmProviderRow) -> String {
    if crate::model_catalog::providers()
        .iter()
        .any(|catalog| catalog.id == provider.id)
    {
        return provider.id.clone();
    }
    find_catalog_provider(
        Some(&provider.id),
        Some(&provider.name),
        Some(&provider.name),
        Some(&provider.base_url),
        Some(&provider.api),
    )
    .map(|catalog| catalog.id.clone())
    .unwrap_or_else(|| provider.id.clone())
}

fn provider_unavailable(reason: &str, message: String) -> Value {
    json!({
        "completed": false,
        "changed": false,
        "reason": reason,
        "providerError": sanitize_error_message(&message, &[]),
    })
}

fn provider_failed(message: String) -> Value {
    json!({
        "completed": false,
        "changed": false,
        "reason": "provider",
        "providerError": sanitize_error_message(&message, &[]),
    })
}

fn provider_skipped(reason: &str) -> Value {
    json!({
        "completed": true,
        "changed": false,
        "skipped": reason,
    })
}

// ---------------------------------------------------------------------------
// Live metadata merge
// ---------------------------------------------------------------------------

struct EffectiveAuto {
    name: Option<String>,
    reasoning: bool,
    input_json: String,
    context_window: Option<i64>,
    max_tokens: Option<i64>,
    cost_input: Option<f64>,
    cost_output: Option<f64>,
    cost_cache_read: Option<f64>,
    cost_cache_write: Option<f64>,
    cost_tiers_json: Option<String>,
    thinking_level_map_json: Option<String>,
}

fn fill_missing_cost_values(
    input: &mut Option<f64>,
    output: &mut Option<f64>,
    cache_read: &mut Option<f64>,
    cache_write: &mut Option<f64>,
) {
    if input.is_some() || output.is_some() || cache_read.is_some() || cache_write.is_some() {
        if input.is_none() {
            *input = Some(0.0);
        }
        if output.is_none() {
            *output = Some(0.0);
        }
        if cache_read.is_none() {
            *cache_read = Some(0.0);
        }
        if cache_write.is_none() {
            *cache_write = Some(0.0);
        }
    }
}

fn decoded_json(raw: Option<&str>) -> Option<Value> {
    raw.and_then(|text| serde_json::from_str::<Value>(text).ok())
}

fn effective_for_existing(row: &LlmModelRow, live: &DiscoveredModel) -> (EffectiveAuto, bool) {
    let overrides: BTreeSet<String> = crate::llm::parse_metadata_overrides(&row.metadata_overrides_json);
    let mut changed = false;

    let mut name = row.name.clone();
    if !overrides.contains("name") {
        if let Some(live_name) = live.name.as_ref() {
            if name.as_deref() != Some(live_name.as_str()) {
                name = Some(live_name.clone());
                changed = true;
            }
        }
    }

    let mut reasoning = row.reasoning;
    if !overrides.contains("reasoning") {
        if let Some(live_reasoning) = live.reasoning {
            if reasoning != live_reasoning {
                reasoning = live_reasoning;
                changed = true;
            }
        }
    }

    let current_input = serde_json::from_str::<Vec<String>>(&row.input_json)
        .unwrap_or_else(|_| vec!["text".to_string()]);
    let mut effective_input = current_input.clone();
    if !overrides.contains("input") {
        if let Some(live_input) = live.input.as_ref() {
            if &current_input != live_input {
                effective_input = live_input.clone();
                changed = true;
            }
        }
    }
    let input_json = serde_json::to_string(&effective_input)
        .unwrap_or_else(|_| "[\"text\"]".to_string());

    let mut context_window = row.context_window;
    if !overrides.contains("context_window") {
        if let Some(live_context) = live.context_window {
            if context_window != Some(live_context) {
                context_window = Some(live_context);
                changed = true;
            }
        }
    }

    let mut max_tokens = row.max_tokens;
    if !overrides.contains("max_tokens") {
        if let Some(live_max) = live.max_tokens {
            if max_tokens != Some(live_max) {
                max_tokens = Some(live_max);
                changed = true;
            }
        }
    }

    let mut cost_input = row.cost_input;
    let mut cost_output = row.cost_output;
    let mut cost_cache_read = row.cost_cache_read;
    let mut cost_cache_write = row.cost_cache_write;
    if !overrides.contains("cost") {
        if let Some(live_cost) = live.cost.as_ref() {
            let before = (cost_input, cost_output, cost_cache_read, cost_cache_write);
            if let Some(value) = live_cost.input {
                cost_input = Some(value);
            }
            if let Some(value) = live_cost.output {
                cost_output = Some(value);
            }
            if let Some(value) = live_cost.cache_read {
                cost_cache_read = Some(value);
            }
            if let Some(value) = live_cost.cache_write {
                cost_cache_write = Some(value);
            }
            fill_missing_cost_values(
                &mut cost_input,
                &mut cost_output,
                &mut cost_cache_read,
                &mut cost_cache_write,
            );
            if (cost_input, cost_output, cost_cache_read, cost_cache_write) != before {
                changed = true;
            }
        }
    }

    let mut cost_tiers_json = row.cost_tiers_json.clone();
    if !overrides.contains("cost_tiers") {
        if let Some(live_tiers) = live.cost_tiers.as_ref() {
            let current = decoded_json(cost_tiers_json.as_deref());
            if current.as_ref() != Some(live_tiers) {
                cost_tiers_json = Some(live_tiers.to_string());
                changed = true;
            }
        }
    }

    let mut thinking_level_map_json = row.thinking_level_map_json.clone();
    if !overrides.contains("thinking_level_map") {
        if let Some(live_map) = live.thinking_level_map.as_ref() {
            let current = decoded_json(thinking_level_map_json.as_deref());
            if current.as_ref() != Some(live_map) {
                thinking_level_map_json = Some(live_map.to_string());
                changed = true;
            }
        }
    }

    (
        EffectiveAuto {
            name,
            reasoning,
            input_json,
            context_window,
            max_tokens,
            cost_input,
            cost_output,
            cost_cache_read,
            cost_cache_write,
            cost_tiers_json,
            thinking_level_map_json,
        },
        changed,
    )
}

struct NewModelFields {
    auto: EffectiveAuto,
    api: Option<String>,
    base_url: Option<String>,
    compat_json: Option<String>,
}

fn new_model_fields(
    live: &DiscoveredModel,
    catalog_model: Option<&crate::model_catalog::CatalogModel>,
) -> NewModelFields {
    let name = live
        .name
        .clone()
        .or_else(|| catalog_model.map(|model| model.name.clone()));
    let reasoning = live
        .reasoning
        .unwrap_or_else(|| catalog_model.is_some_and(|model| model.reasoning));
    let input = live
        .input
        .clone()
        .or_else(|| {
            catalog_model
                .map(|model| model.input.clone())
                .filter(|items| !items.is_empty())
        })
        .unwrap_or_else(|| vec!["text".to_string()]);
    let input_json = serde_json::to_string(&input)
        .unwrap_or_else(|_| "[\"text\"]".to_string());
    let context_window = live
        .context_window
        .or_else(|| catalog_model.and_then(|model| model.context_window));
    let max_tokens = live
        .max_tokens
        .or_else(|| catalog_model.and_then(|model| model.max_tokens));

    let catalog_cost = catalog_model.and_then(|model| model.cost.as_ref());
    let mut cost_input = catalog_cost.map(|cost| cost.input);
    let mut cost_output = catalog_cost.map(|cost| cost.output);
    let mut cost_cache_read = catalog_cost.map(|cost| cost.cache_read);
    let mut cost_cache_write = catalog_cost.map(|cost| cost.cache_write);
    if let Some(live_cost) = live.cost.as_ref() {
        if let Some(value) = live_cost.input {
            cost_input = Some(value);
        }
        if let Some(value) = live_cost.output {
            cost_output = Some(value);
        }
        if let Some(value) = live_cost.cache_read {
            cost_cache_read = Some(value);
        }
        if let Some(value) = live_cost.cache_write {
            cost_cache_write = Some(value);
        }
    }
    fill_missing_cost_values(
        &mut cost_input,
        &mut cost_output,
        &mut cost_cache_read,
        &mut cost_cache_write,
    );

    let cost_tiers = live
        .cost_tiers
        .clone()
        .or_else(|| catalog_model.and_then(|model| model.cost_tiers.clone()));
    let thinking_level_map = live
        .thinking_level_map
        .clone()
        .or_else(|| catalog_model.and_then(|model| model.thinking_level_map.clone()));
    let api = catalog_model.map(|model| model.api.clone());
    let base_url = catalog_model.map(|model| model.base_url.clone());
    let compat_json = catalog_model
        .and_then(|model| model.compat.clone())
        .map(|value| value.to_string());

    NewModelFields {
        auto: EffectiveAuto {
            name,
            reasoning,
            input_json,
            context_window,
            max_tokens,
            cost_input,
            cost_output,
            cost_cache_read,
            cost_cache_write,
            cost_tiers_json: cost_tiers.map(|value| value.to_string()),
            thinking_level_map_json: thinking_level_map.map(|value| value.to_string()),
        },
        api,
        base_url,
        compat_json,
    }
}

async fn provider_model_rows(pool: &DbPool, provider_id: &str) -> anyhow::Result<Vec<LlmModelRow>> {
    Ok(sqlx::query_as(
        "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
         input_limits_json, context_window, max_tokens, cost_input, cost_output, \
         cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
         thinking_level_map_json, is_enabled, is_default, sort_order, metadata_overrides_json \
         FROM llm_models WHERE provider_id = ? ORDER BY sort_order, model_id",
    )
    .bind(provider_id)
    .fetch_all(pool)
    .await?)
}

async fn merge_refreshed_models(
    pool: &DbPool,
    provider: &LlmProviderRow,
    discovered: &[DiscoveredModel],
) -> anyhow::Result<bool> {
    let catalog_provider = find_catalog_provider(
        Some(&provider.id),
        Some(&provider.name),
        Some(&provider.name),
        Some(&provider.base_url),
        Some(&provider.api),
    );
    let mut tx = pool.begin().await?;
    let existing: Vec<LlmModelRow> = sqlx::query_as(
        "SELECT id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
         input_limits_json, context_window, max_tokens, cost_input, cost_output, \
         cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
         thinking_level_map_json, is_enabled, is_default, sort_order, metadata_overrides_json \
         FROM llm_models WHERE provider_id = ? ORDER BY sort_order, model_id",
    )
    .bind(&provider.id)
    .fetch_all(&mut *tx)
    .await?;

    let mut by_model: HashMap<String, LlmModelRow> = existing
        .iter()
        .cloned()
        .map(|row| (row.model_id.clone(), row))
        .collect();
    let mut next_sort_order = existing
        .iter()
        .map(|row| row.sort_order)
        .max()
        .map(|value| value.saturating_add(1))
        .unwrap_or(0);
    let mut changed = false;

    for live in discovered {
        if let Some(row) = by_model.remove(&live.model_id) {
            let (effective, row_changed) = effective_for_existing(&row, live);
            if !row_changed {
                continue;
            }
            sqlx::query(
                "UPDATE llm_models SET name = ?, reasoning = ?, input_json = ?, \
                 context_window = ?, max_tokens = ?, cost_input = ?, cost_output = ?, \
                 cost_cache_read = ?, cost_cache_write = ?, cost_tiers_json = ?, \
                 thinking_level_map_json = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
            )
            .bind(&effective.name)
            .bind(effective.reasoning)
            .bind(&effective.input_json)
            .bind(effective.context_window)
            .bind(effective.max_tokens)
            .bind(effective.cost_input)
            .bind(effective.cost_output)
            .bind(effective.cost_cache_read)
            .bind(effective.cost_cache_write)
            .bind(&effective.cost_tiers_json)
            .bind(&effective.thinking_level_map_json)
            .bind(&row.id)
            .execute(&mut *tx)
            .await?;
            changed = true;
            continue;
        }

        let catalog_model = catalog_provider.and_then(|catalog| {
            catalog
                .models
                .iter()
                .find(|model| model.model_id == live.model_id)
                .or_else(|| {
                    catalog
                        .models
                        .iter()
                        .find(|model| model.model_id.eq_ignore_ascii_case(&live.model_id))
                })
        });
        let fields = new_model_fields(live, catalog_model);
        let id = gen_prefix_random_id("lm", 16);
        sqlx::query(
            "INSERT INTO llm_models \
             (id, provider_id, model_id, name, api, base_url, reasoning, input_json, \
              input_limits_json, context_window, max_tokens, cost_input, cost_output, \
              cost_cache_read, cost_cache_write, cost_tiers_json, headers_json, compat_json, \
              thinking_level_map_json, is_enabled, is_default, sort_order, metadata_overrides_json, \
              created_by, updated_by) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, 1, 0, ?, '{}', \
              'refresh', 'refresh')",
        )
        .bind(&id)
        .bind(&provider.id)
        .bind(&live.model_id)
        .bind(&fields.auto.name)
        .bind(&fields.api)
        .bind(&fields.base_url)
        .bind(fields.auto.reasoning)
        .bind(&fields.auto.input_json)
        .bind(fields.auto.context_window)
        .bind(fields.auto.max_tokens)
        .bind(fields.auto.cost_input)
        .bind(fields.auto.cost_output)
        .bind(fields.auto.cost_cache_read)
        .bind(fields.auto.cost_cache_write)
        .bind(&fields.auto.cost_tiers_json)
        .bind(&fields.compat_json)
        .bind(&fields.auto.thinking_level_map_json)
        .bind(next_sort_order)
        .execute(&mut *tx)
        .await?;
        next_sort_order = next_sort_order.saturating_add(1);
        changed = true;
    }

    tx.commit().await?;
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Refresh entry points
// ---------------------------------------------------------------------------

async fn refresh_provider_inner(
    pool: &DbPool,
    provider_id: &str,
    force: bool,
    timeout: Duration,
) -> Value {
    let Some(provider) = get_provider_row(pool, provider_id)
        .await
        .ok()
        .flatten()
    else {
        return provider_unavailable("provider_not_found", "provider not found".to_string());
    };

    if !force && !provider.is_enabled {
        return provider_skipped("disabled");
    }

    if let Some(message) = endpoint_unavailable(&provider) {
        if !force {
            return provider_skipped("no_model_list");
        }
        return provider_unavailable("endpoint", message);
    }

    let secrets = match resolve_refresh_auth(pool, &provider).await {
        Ok(secrets) => secrets,
        Err(message) => {
            if !force {
                return provider_skipped("auth_unavailable");
            }
            return provider_unavailable("auth", message);
        }
    };

    if !force {
        let state = read_provider_refresh_state(pool, provider_id)
            .await
            .ok()
            .flatten();
        let ttl_provider_id = effective_ttl_provider_id(&provider);
        if let Some(reason) = provider_refresh_skip_reason(
            state.as_ref(),
            &ttl_provider_id,
            &provider.base_url,
            now_ms(),
        ) {
            return provider_skipped(reason);
        }
    }

    let at_ms = now_ms();
    match crate::llm::fetch_provider_models_with_timeout(pool, &provider, timeout).await
    {
        Err((message, _)) => {
            let sanitized = sanitize_error_message(&message, &secrets);
            let _ = record_provider_refresh_failure(pool, provider_id, &sanitized, at_ms).await;
            provider_failed(sanitized)
        }
        Ok((status, body)) => {
            if !status.is_success() {
                let message = format!("upstream returned HTTP {}", status.as_u16());
                let _ = record_provider_refresh_failure(pool, provider_id, &message, at_ms).await;
                return provider_failed(message);
            }
            let models = match parse_model_list_or_error(&body) {
                Ok(models) => models,
                Err(message) => {
                    let sanitized = sanitize_error_message(&message, &secrets);
                    let _ =
                        record_provider_refresh_failure(pool, provider_id, &sanitized, at_ms).await;
                    return provider_failed(sanitized);
                }
            };
            if models.is_empty() {
                let message = "upstream returned no chat models".to_string();
                let _ = record_provider_refresh_failure(pool, provider_id, &message, at_ms).await;
                return provider_failed(message);
            }
            let model_count = models.len();
            match merge_refreshed_models(pool, &provider, &models).await {
                Ok(changed) => {
                    let _ = record_provider_refresh_success(pool, provider_id, at_ms).await;
                    if changed {
                        crate::llm::invalidate_llm_cache_for_pool(pool);
                    }
                    json!({
                        "completed": true,
                        "changed": changed,
                        "source": "provider",
                        "models": model_count,
                    })
                }
                Err(error) => {
                    let message = sanitize_error_message(
                        &format!("failed to store refreshed models: {error}"),
                        &secrets,
                    );
                    let _ =
                        record_provider_refresh_failure(pool, provider_id, &message, at_ms).await;
                    provider_failed(message)
                }
            }
        }
    }
}

pub async fn refresh_provider(pool: &DbPool, provider_id: &str, force: bool) -> Value {
    refresh_provider_with_timeout(
        pool,
        provider_id,
        force,
        crate::llm::DEFAULT_DISCOVERY_TIMEOUT,
    )
    .await
}

pub(crate) async fn refresh_provider_with_timeout(
    pool: &DbPool,
    provider_id: &str,
    force: bool,
    timeout: Duration,
) -> Value {
    let slot = flight_slot(pool, provider_id);
    refresh_provider_single_flight(slot, || {
        refresh_provider_inner(pool, provider_id, force, timeout)
    })
    .await
}

static STALE_SWEEP_POOLS: Lazy<Mutex<HashSet<usize>>> = Lazy::new(|| Mutex::new(HashSet::new()));

struct SweepResetGuard {
    pool_id: usize,
}

impl Drop for SweepResetGuard {
    fn drop(&mut self) {
        let mut active = STALE_SWEEP_POOLS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        active.remove(&self.pool_id);
    }
}

async fn refresh_stale(pool: &DbPool) -> Value {
    let pool_id = pool_cache_identity(pool);
    {
        let mut active = STALE_SWEEP_POOLS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !active.insert(pool_id) {
            return provider_skipped("in-flight");
        }
    }
    let _reset = SweepResetGuard { pool_id };

    let providers: Vec<LlmProviderRow> = match sqlx::query_as(
        "SELECT id, name, api, base_url, api_key, headers_json, compat_json, is_enabled, sort_order, \
         auth_type, auth_version FROM llm_providers ORDER BY sort_order, name COLLATE NOCASE",
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            return provider_failed(format!("failed to load providers: {error}"));
        }
    };

    let now = now_ms();
    let mut due_ids: Vec<String> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    for provider in providers {
        if !provider.is_enabled {
            skipped.push(json!({ "provider": provider.id, "reason": "disabled" }));
            continue;
        }
        if endpoint_unavailable(&provider).is_some() {
            skipped.push(json!({ "provider": provider.id, "reason": "no_model_list" }));
            continue;
        }
        if let Err(message) = resolve_refresh_auth(pool, &provider).await {
            skipped.push(json!({
                "provider": provider.id,
                "reason": "auth_unavailable",
                "providerError": sanitize_error_message(&message, &[]),
            }));
            continue;
        }
        let state = read_provider_refresh_state(pool, &provider.id)
            .await
            .ok()
            .flatten();
        let ttl_provider_id = effective_ttl_provider_id(&provider);
        if let Some(reason) = provider_refresh_skip_reason(
            state.as_ref(),
            &ttl_provider_id,
            &provider.base_url,
            now,
        ) {
            skipped.push(json!({ "provider": provider.id, "reason": reason }));
            continue;
        }
        due_ids.push(provider.id);
    }

    let mut results: Vec<(String, Value)> = Vec::new();
    for chunk in due_ids.chunks(MAX_REFRESH_CONCURRENCY) {
        let futures = chunk
            .iter()
            .map(|provider_id| refresh_provider(pool, provider_id, false));
        let batch = futures::future::join_all(futures).await;
        for (provider_id, result) in chunk.iter().zip(batch) {
            results.push((provider_id.clone(), result));
        }
    }

    let mut changed = false;
    let mut refreshed: Vec<String> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    for (provider_id, result) in results {
        if result.get("changed").and_then(Value::as_bool) == Some(true) {
            changed = true;
        }
        if result.get("completed").and_then(Value::as_bool) == Some(true) {
            if let Some(skip_reason) = result.get("skipped").and_then(Value::as_str) {
                skipped.push(json!({ "provider": provider_id, "reason": skip_reason }));
            } else {
                refreshed.push(provider_id);
            }
        } else {
            let mut entry = serde_json::Map::new();
            entry.insert("provider".to_string(), Value::String(provider_id));
            entry.insert(
                "reason".to_string(),
                result.get("reason").cloned().unwrap_or(Value::Null),
            );
            if let Some(error) = result.get("providerError") {
                entry.insert("providerError".to_string(), error.clone());
            }
            failed.push(Value::Object(entry));
        }
    }

    json!({
        "completed": true,
        "changed": changed,
        "refreshed": refreshed,
        "failed": failed,
        "skipped": skipped,
    })
}

pub async fn refresh_request(
    pool: &DbPool,
    provider: Option<&str>,
    stale: bool,
    force: bool,
) -> Value {
    let provider = provider
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if let Some(provider) = provider {
        let force_provider = if stale { force } else { true };
        return refresh_provider(pool, &provider, force_provider).await;
    }
    if stale || force {
        return refresh_stale(pool).await;
    }
    provider_skipped("no_provider")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::sync::{Arc, Mutex};

    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{HeaderMap, Request, StatusCode, Uri};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::{Json, Router};
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    use crate::llm::{
        catalog, create_model, create_provider, list_providers, read_provider_refresh_state,
        record_provider_refresh_failure, set_default_model,
        update_model, update_provider, CostInput, LlmState, ModelCreate, ModelUpdate,
        ProviderCreate, ProviderUpdate, ProviderView,
    };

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

    fn provider_create(name: &str, base_url: &str, api_key: Option<&str>) -> ProviderCreate {
        ProviderCreate {
            name: name.to_string(),
            api: Some("openai-completions".to_string()),
            base_url: base_url.to_string(),
            api_key: api_key.map(str::to_string),
            headers: None,
            compat: None,
            is_enabled: Some(true),
            sort_order: None,
        }
    }

    fn model_create(
        model_id: &str,
        name: Option<&str>,
        context_window: Option<i64>,
        max_tokens: Option<i64>,
        enabled: bool,
        sort_order: Option<i64>,
    ) -> ModelCreate {
        ModelCreate {
            model_id: model_id.to_string(),
            name: name.map(str::to_string),
            api: None,
            base_url: None,
            reasoning: Some(false),
            input: Some(vec!["text".to_string()]),
            input_limits: None,
            context_window,
            max_tokens,
            cost: Some(CostInput {
                input: Some(0.1),
                output: Some(0.2),
                cache_read: Some(0.01),
                cache_write: Some(0.02),
            }),
            cost_tiers: None,
            headers: None,
            compat: None,
            thinking_level_map: None,
            is_enabled: Some(enabled),
            sort_order,
        }
    }

    fn model_patch() -> ModelUpdate {
        ModelUpdate {
            model_id: None,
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
            is_enabled: None,
            sort_order: None,
        }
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

    #[derive(Clone)]
    struct MockState {
        status: u16,
        body: String,
        delay: Duration,
        hits: Arc<AtomicUsize>,
        auth: Arc<Mutex<Vec<Option<String>>>>,
    }

    async fn mock_models_handler(
        State(state): State<MockState>,
        headers: HeaderMap,
    ) -> impl IntoResponse {
        state.hits.fetch_add(1, AtomicOrdering::SeqCst);
        if !state.delay.is_zero() {
            tokio::time::sleep(state.delay).await;
        }
        if let Ok(mut guard) = state.auth.lock() {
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
    ) -> (String, Arc<AtomicUsize>, Arc<Mutex<Vec<Option<String>>>>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let auth = Arc::new(Mutex::new(Vec::new()));
        let state = MockState {
            status,
            body: body.into(),
            delay,
            hits: hits.clone(),
            auth: auth.clone(),
        };
        let app = Router::new()
            .route("/v1/models", get(mock_models_handler))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/v1"), hits, auth)
    }

    #[derive(Clone)]
    struct SweepMockState {
        delay: Duration,
        hits: Arc<AtomicUsize>,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    }

    async fn sweep_mock_handler(
        State(state): State<SweepMockState>,
        uri: Uri,
    ) -> impl IntoResponse {
        let now_active = state.active.fetch_add(1, AtomicOrdering::SeqCst) + 1;
        state.max_active.fetch_max(now_active, AtomicOrdering::SeqCst);
        state.hits.fetch_add(1, AtomicOrdering::SeqCst);
        tokio::time::sleep(state.delay).await;
        let segment = uri
            .path()
            .trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or("x")
            .to_string();
        state.active.fetch_sub(1, AtomicOrdering::SeqCst);
        Json(json!({ "data": [{ "id": format!("model-{segment}") }] }))
    }

    async fn spawn_sweep_server(
        delay: Duration,
    ) -> (String, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let state = SweepMockState {
            delay,
            hits: hits.clone(),
            active,
            max_active: max_active.clone(),
        };
        let app = Router::new()
            .fallback(sweep_mock_handler)
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind sweep server");
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), hits, max_active)
    }

    fn find_provider<'a>(providers: &'a [ProviderView], id: &str) -> &'a ProviderView {
        providers
            .iter()
            .find(|provider| provider.id == id)
            .expect("provider present")
    }

    #[test]
    fn refresh_due_respects_provider_ttls_and_backoff() {
        let now = 10_000_000i64;
        let fresh_custom = ProviderRefreshState {
            provider_id: "custom".into(),
            last_success_at: Some(now),
            last_attempt_at: Some(now),
            failures: 0,
            backoff_until: None,
            last_error: None,
        };
        assert!(!provider_refresh_due(
            Some(&fresh_custom),
            "custom",
            "https://custom.example/v1",
            now + 60 * 60 * 1000 - 1
        ));
        assert!(provider_refresh_due(
            Some(&fresh_custom),
            "custom",
            "https://custom.example/v1",
            now + 60 * 60 * 1000
        ));

        let fresh_local = ProviderRefreshState {
            provider_id: "custom".into(),
            last_success_at: Some(now),
            last_attempt_at: Some(now),
            failures: 0,
            backoff_until: None,
            last_error: None,
        };
        assert!(!provider_refresh_due(
            Some(&fresh_local),
            "custom",
            "http://127.0.0.1:11434/v1",
            now + 5 * 60 * 1000 - 1
        ));
        assert!(provider_refresh_due(
            Some(&fresh_local),
            "custom",
            "http://127.0.0.1:11434/v1",
            now + 5 * 60 * 1000
        ));

        let fresh_gateway = ProviderRefreshState {
            provider_id: "openrouter".into(),
            last_success_at: Some(now),
            last_attempt_at: Some(now),
            failures: 0,
            backoff_until: None,
            last_error: None,
        };
        assert!(!provider_refresh_due(
            Some(&fresh_gateway),
            "openrouter",
            "https://openrouter.ai/api/v1",
            now + 3 * 60 * 60 * 1000 - 1
        ));
        assert!(provider_refresh_due(
            Some(&fresh_gateway),
            "openrouter",
            "https://openrouter.ai/api/v1",
            now + 3 * 60 * 60 * 1000
        ));

        let fresh_builtin = ProviderRefreshState {
            provider_id: "deepseek".into(),
            last_success_at: Some(now),
            last_attempt_at: Some(now),
            failures: 0,
            backoff_until: None,
            last_error: None,
        };
        assert!(!provider_refresh_due(
            Some(&fresh_builtin),
            "deepseek",
            "https://api.deepseek.com",
            now + 12 * 60 * 60 * 1000 - 1
        ));
        assert!(provider_refresh_due(
            Some(&fresh_builtin),
            "deepseek",
            "https://api.deepseek.com",
            now + 12 * 60 * 60 * 1000
        ));

        let backed_off = ProviderRefreshState {
            provider_id: "custom".into(),
            last_success_at: Some(now),
            last_attempt_at: Some(now),
            failures: 1,
            backoff_until: Some(now + 2 * 60 * 60 * 1000),
            last_error: Some("boom".into()),
        };
        // The 1h custom TTL has elapsed at +1h, but the 2h backoff still blocks.
        assert!(!provider_refresh_due(
            Some(&backed_off),
            "custom",
            "https://custom.example/v1",
            now + 60 * 60 * 1000
        ));
        assert!(provider_refresh_due(
            Some(&backed_off),
            "custom",
            "https://custom.example/v1",
            now + 2 * 60 * 60 * 1000
        ));
        // The 5m loopback TTL also elapsed, but backoff still blocks it.
        assert!(!provider_refresh_due(
            Some(&backed_off),
            "custom",
            "http://127.0.0.1:11434/v1",
            now + 5 * 60 * 1000 + 1
        ));

        let reset = ProviderRefreshState {
            failures: 0,
            backoff_until: None,
            last_error: None,
            ..backed_off
        };
        assert!(reset.backoff_until.is_none());
        assert_eq!(reset.failures, 0);
    }

    #[tokio::test]
    async fn stale_refresh_respects_ttl_backoff_and_explicit_bypasses_both() {
        let pool = test_pool().await;
        let (base, hits, _) = spawn_models_server(
            200,
            r#"{"data":[{"id":"m1","display_name":"Model One"}]}"#,
            Duration::ZERO,
        )
        .await;
        let provider = create_provider(
            &pool,
            provider_create("Stale Provider", &base, Some("sk-refresh-secret-123")),
            "admin",
        )
        .await
        .unwrap();

        let first = refresh_request(&pool, Some(&provider.id), true, false).await;
        assert_eq!(first["completed"], true);
        assert_eq!(first["changed"], true);
        assert_eq!(first["source"], "provider");
        assert_eq!(first["models"], 1);
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);

        let fresh = refresh_request(&pool, Some(&provider.id), true, false).await;
        assert_eq!(fresh["completed"], true);
        assert_eq!(fresh["changed"], false);
        assert_eq!(fresh["skipped"], "fresh");
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);

        record_provider_refresh_failure(&pool, &provider.id, "upstream failed", now_ms())
            .await
            .unwrap();
        let blocked = refresh_request(&pool, Some(&provider.id), true, false).await;
        assert_eq!(blocked["completed"], true);
        assert_eq!(blocked["changed"], false);
        assert_eq!(blocked["skipped"], "backoff");
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);

        let forced = refresh_request(&pool, Some(&provider.id), false, true).await;
        assert_eq!(forced["completed"], true);
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 2);
        let state = read_provider_refresh_state(&pool, &provider.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(state.failures, 0);
        assert_eq!(state.backoff_until, None);
        assert_eq!(state.last_error, None);
    }

    #[tokio::test]
    async fn per_provider_single_flight_coalesces_concurrent_requests() {
        let pool = test_pool().await;
        let (base, hits, _) = spawn_models_server(
            200,
            r#"{"data":[{"id":"single-flight-model","display_name":"Single Flight"}]}"#,
            Duration::from_millis(140),
        )
        .await;
        let provider = create_provider(
            &pool,
            provider_create("Single Flight Provider", &base, Some("sk-single")),
            "admin",
        )
        .await
        .unwrap();

        let (first, second) = tokio::join!(
            refresh_provider(&pool, &provider.id, true),
            refresh_provider(&pool, &provider.id, true)
        );
        assert_eq!(first["completed"], true);
        assert_eq!(second["completed"], true);
        assert_eq!(first["changed"], true);
        assert_eq!(second["changed"], true);
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);
    }

    #[tokio::test]
    async fn global_stale_sweep_is_single_instance_and_caps_concurrency() {
        let pool = test_pool().await;
        let (base, hits, max_active) =
            spawn_sweep_server(Duration::from_millis(140)).await;
        let mut ids = Vec::new();
        for index in 1..=3 {
            let provider = create_provider(
                &pool,
                provider_create(
                    &format!("Sweep Provider {index}"),
                    &format!("{base}/p{index}/v1"),
                    None,
                ),
                "admin",
            )
            .await
            .unwrap();
            ids.push(provider.id);
        }

        let (first, second) = tokio::join!(
            refresh_request(&pool, None, true, false),
            refresh_request(&pool, None, true, false)
        );
        let results = [first, second];
        let in_flight = results
            .iter()
            .filter(|result| result["skipped"] == "in-flight")
            .count();
        let completed = results
            .iter()
            .filter(|result| result["completed"] == true && result["skipped"] != "in-flight")
            .count();
        assert_eq!(in_flight, 1);
        assert_eq!(completed, 1);
        let sweep = results
            .iter()
            .find(|result| result["completed"] == true && result["skipped"] != "in-flight")
            .unwrap();
        assert_eq!(sweep["changed"], true);
        assert_eq!(sweep["refreshed"].as_array().unwrap().len(), 3);
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 3);
        assert_eq!(max_active.load(AtomicOrdering::SeqCst), 2);

        for (index, id) in ids.iter().enumerate() {
            let providers = list_providers(&pool, true).await.unwrap();
            let provider = find_provider(&providers, id);
            let model_ids: Vec<String> = provider
                .models
                .iter()
                .map(|model| model.model_id.clone())
                .collect();
            assert_eq!(model_ids, vec![format!("model-p{}", index + 1)]);
        }

        let again = refresh_request(&pool, None, true, false).await;
        assert_eq!(again["completed"], true);
        assert_eq!(again["changed"], false);
        assert!(again["refreshed"].as_array().unwrap().is_empty());
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 3);
    }

    #[tokio::test]
    async fn refresh_failures_preserve_existing_models_and_record_backoff() {
        let pool = test_pool().await;
        let key = "sk-failure-secret-zzz";
        let cases: Vec<(&str, u16, String, Duration, Duration)> = vec![
            (
                "http-500",
                500,
                format!(r#"{{"error":"bad key {key}"}}"#),
                Duration::ZERO,
                Duration::from_secs(1),
            ),
            (
                "empty-list",
                200,
                r#"{"data":[]}"#.to_string(),
                Duration::ZERO,
                Duration::from_secs(1),
            ),
            (
                "invalid-json",
                200,
                "not json".to_string(),
                Duration::ZERO,
                Duration::from_secs(1),
            ),
            (
                "timeout",
                200,
                r#"{"data":[{"id":"late"}]}"#.to_string(),
                Duration::from_millis(260),
                Duration::from_millis(50),
            ),
        ];
        for (label, status, body, delay, timeout) in cases {
            let (base, _, _) = spawn_models_server(status, body, delay).await;
            let provider = create_provider(
                &pool,
                provider_create(&format!("Failure {label}"), &base, Some(key)),
                "admin",
            )
            .await
            .unwrap();
            let existing = create_model(
                &pool,
                &provider.id,
                model_create("old-model", Some("Old Name"), Some(4096), Some(512), true, None),
                "admin",
            )
            .await
            .unwrap();

            let response = if timeout >= Duration::from_secs(1) {
                refresh_provider(&pool, &provider.id, true).await
            } else {
                refresh_provider_with_timeout(&pool, &provider.id, true, timeout).await
            };
            assert_eq!(response["completed"], false, "{label}: {response}");
            assert_eq!(response["changed"], false, "{label}");
            assert_eq!(response["reason"], "provider", "{label}: {response}");
            let error = response["providerError"].as_str().unwrap_or_default();
            assert!(!error.is_empty(), "{label}");
            assert!(!error.contains(key), "{label}: {error}");

            let providers = list_providers(&pool, true).await.unwrap();
            let stored = find_provider(&providers, &provider.id);
            assert_eq!(stored.models.len(), 1, "{label}");
            assert_eq!(stored.models[0].id, existing.id, "{label}");
            assert_eq!(stored.models[0].name.as_deref(), Some("Old Name"), "{label}");

            let state = read_provider_refresh_state(&pool, &provider.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(state.failures, 1, "{label}");
            assert!(state.backoff_until.unwrap_or(0) > now_ms(), "{label}");
        }
    }

    #[tokio::test]
    async fn refresh_merges_live_metadata_with_catalog_baseline_and_keeps_models() {
        let pool = test_pool().await;
        let (base, _, _) = spawn_models_server(
            200,
            r#"{
                "data": [
                    {
                        "id": "deepseek-flash",
                        "display_name": "Live Flash",
                        "context_length": 128000,
                        "max_output_tokens": 8192,
                        "reasoning": true,
                        "supported_efforts": ["low", "high", "max"],
                        "modalities": { "input": ["text", "image/jpeg"] },
                        "cost": {
                            "text": {
                                "input": { "price": 0.15, "cache": { "read": 0.003 } },
                                "output": { "price": 0.6 }
                            }
                        },
                        "cost_tiers": [{ "inputTokensAbove": 100000, "input": 0.3 }]
                    },
                    {
                        "id": "deepseek-v4-pro",
                        "display_name": "Live Pro",
                        "context_window": 200000
                    },
                    {
                        "id": "brand-new-chat",
                        "display_name": "Brand New",
                        "limit": { "context": 32000, "output": 4096 }
                    }
                ]
            }"#,
            Duration::ZERO,
        )
        .await;
        // Name matches the bundled catalog provider, base URL stays local.
        let provider = create_provider(
            &pool,
            provider_create("DeepSeek", &base, None),
            "admin",
        )
        .await
        .unwrap();
        let existing = create_model(
            &pool,
            &provider.id,
            ModelCreate {
                sort_order: Some(5),
                name: Some("Old Flash".into()),
                context_window: Some(1000),
                max_tokens: Some(100),
                ..model_create("deepseek-flash", None, None, None, true, Some(5))
            },
            "admin",
        )
        .await
        .unwrap();
        set_default_model(&pool, &existing.id).await.unwrap();
        let keep = create_model(
            &pool,
            &provider.id,
            model_create(
                "keep-old",
                Some("Keep Old"),
                Some(2048),
                Some(256),
                false,
                Some(9),
            ),
            "admin",
        )
        .await
        .unwrap();

        let response = refresh_provider(&pool, &provider.id, true).await;
        assert_eq!(response["completed"], true);
        assert_eq!(response["changed"], true);
        assert_eq!(response["models"], 3);

        let providers = list_providers(&pool, true).await.unwrap();
        let stored = find_provider(&providers, &provider.id);
        assert_eq!(stored.models.len(), 4);

        let flash = stored
            .models
            .iter()
            .find(|model| model.model_id == "deepseek-flash")
            .unwrap();
        assert_eq!(flash.name.as_deref(), Some("Live Flash"));
        assert_eq!(flash.context_window, Some(128000));
        assert_eq!(flash.max_tokens, Some(8192));
        assert_eq!(flash.reasoning, true);
        assert_eq!(flash.input, vec!["text", "image"]);
        let cost = flash.cost.as_ref().unwrap();
        assert_eq!(cost.input, 0.15);
        assert_eq!(cost.output, 0.6);
        assert_eq!(cost.cache_read, 0.003);
        assert!(flash.thinking_level_map.is_some());
        assert_eq!(flash.is_enabled, true);
        assert_eq!(flash.is_default, true);
        assert_eq!(flash.sort_order, 5);

        let old_keep = stored
            .models
            .iter()
            .find(|model| model.id == keep.id)
            .unwrap();
        assert_eq!(old_keep.name.as_deref(), Some("Keep Old"));
        assert_eq!(old_keep.is_enabled, false);
        assert_eq!(old_keep.sort_order, 9);

        // Existing catalog model not in DB gets offline baseline + live overlay.
        let pro = stored
            .models
            .iter()
            .find(|model| model.model_id == "deepseek-v4-pro")
            .unwrap();
        assert_eq!(pro.name.as_deref(), Some("Live Pro"));
        assert_eq!(pro.context_window, Some(200000));
        assert_eq!(pro.max_tokens, Some(384000));
        assert_eq!(pro.reasoning, true);
        assert_eq!(pro.input, vec!["text"]);
        assert_eq!(pro.cost.as_ref().unwrap().input, 1.32);
        assert_eq!(pro.api.as_deref(), Some("openai-completions"));
        assert_eq!(pro.base_url.as_deref(), Some("https://api.deepseek.com"));
        assert!(pro.compat.is_some());
        assert!(pro.thinking_level_map.is_some());
        assert_eq!(pro.is_enabled, true);
        assert_eq!(pro.is_default, false);
        assert!(pro.sort_order > 9);

        let brand_new = stored
            .models
            .iter()
            .find(|model| model.model_id == "brand-new-chat")
            .unwrap();
        assert_eq!(brand_new.name.as_deref(), Some("Brand New"));
        assert_eq!(brand_new.context_window, Some(32000));
        assert_eq!(brand_new.max_tokens, Some(4096));
        assert_eq!(brand_new.is_enabled, true);
        assert_eq!(brand_new.is_default, false);
        assert_eq!(brand_new.api, None);
        assert_eq!(brand_new.base_url, None);
    }

    #[tokio::test]
    async fn refresh_protects_manual_overrides_and_user_fields() {
        let pool = test_pool().await;
        let (base, _, _) = spawn_models_server(
            200,
            r#"{
                "data": [{
                    "id": "manual-model",
                    "display_name": "Live Name",
                    "context_window": 100000,
                    "max_tokens": 9999,
                    "reasoning": true,
                    "supported_efforts": ["high"],
                    "modalities": { "input": ["text", "image"] },
                    "cost": {
                        "text": {
                            "input": { "price": 0.5, "cache": { "read": 0.05 } },
                            "output": { "price": 1.5 },
                            "cache": { "write": 0.06 }
                        }
                    },
                    "cost_tiers": [{ "inputTokensAbove": 50000 }]
                }]
            }"#,
            Duration::ZERO,
        )
        .await;
        let provider = create_provider(
            &pool,
            provider_create("Manual Provider", &base, Some("sk-manual-secret")),
            "admin",
        )
        .await
        .unwrap();
        let model = create_model(
            &pool,
            &provider.id,
            ModelCreate {
                model_id: "manual-model".into(),
                name: Some("Admin Name".into()),
                api: Some("anthropic-messages".into()),
                base_url: Some("https://override.example/v1".into()),
                reasoning: Some(false),
                input: Some(vec!["text".into()]),
                input_limits: None,
                context_window: Some(500000),
                max_tokens: Some(1000),
                cost: Some(CostInput {
                    input: Some(1.0),
                    output: Some(2.0),
                    cache_read: Some(0.3),
                    cache_write: Some(0.4),
                }),
                cost_tiers: Some(json!([{"old": true}])),
                headers: Some(json!({"X-Keep": "yes"})),
                compat: Some(json!({"keep": true})),
                thinking_level_map: Some(json!({"high": "old"})),
                is_enabled: Some(false),
                sort_order: Some(7),
            },
            "admin",
        )
        .await
        .unwrap();

        let mut name_override = model_patch();
        name_override.name = Some("Admin Name".into());
        name_override.context_window = Some(500000);
        update_model(&pool, &model.id, name_override, "admin")
            .await
            .unwrap();

        let response = refresh_provider(&pool, &provider.id, true).await;
        assert_eq!(response["completed"], true);
        assert_eq!(response["changed"], true);

        let providers = list_providers(&pool, true).await.unwrap();
        let stored = &find_provider(&providers, &provider.id).models[0];
        assert_eq!(stored.name.as_deref(), Some("Admin Name"));
        assert_eq!(stored.context_window, Some(500000));
        assert_eq!(stored.max_tokens, Some(9999));
        assert_eq!(stored.reasoning, true);
        assert_eq!(stored.input, vec!["text", "image"]);
        assert_eq!(stored.cost.as_ref().unwrap().input, 0.5);
        assert_eq!(stored.cost.as_ref().unwrap().output, 1.5);
        assert_eq!(stored.cost.as_ref().unwrap().cache_read, 0.05);
        assert_eq!(stored.cost.as_ref().unwrap().cache_write, 0.06);
        assert!(stored.cost.as_ref().unwrap().tiers.is_some());
        assert!(stored.thinking_level_map.is_some());
        assert_eq!(stored.api.as_deref(), Some("anthropic-messages"));
        assert_eq!(stored.base_url.as_deref(), Some("https://override.example/v1"));
        assert_eq!(stored.headers.as_ref().unwrap()["X-Keep"], "yes");
        assert_eq!(stored.compat.as_ref().unwrap()["keep"], true);
        assert_eq!(stored.is_enabled, false);
        assert_eq!(stored.sort_order, 7);
    }

    #[tokio::test]
    async fn stale_skips_disabled_unusable_auth_and_no_model_list() {
        let pool = test_pool().await;
        let (base, hits, _) = spawn_models_server(
            200,
            r#"{"data":[{"id":"never"}]}"#,
            Duration::ZERO,
        )
        .await;
        let disabled = create_provider(
            &pool,
            ProviderCreate {
                is_enabled: Some(false),
                ..provider_create("Disabled Provider", &base, None)
            },
            "admin",
        )
        .await
        .unwrap();
        let missing_key = create_provider(
            &pool,
            provider_create("Missing Key Provider", &base, None),
            "admin",
        )
        .await
        .unwrap();
        sqlx::query("UPDATE llm_providers SET auth_type = 'api_key', api_key = NULL WHERE id = ?")
            .bind(&missing_key.id)
            .execute(&pool)
            .await
            .unwrap();
        let unsupported = create_provider(
            &pool,
            provider_create("No List Provider", &base, None),
            "admin",
        )
        .await
        .unwrap();
        sqlx::query("UPDATE llm_providers SET api = 'unsupported-api' WHERE id = ?")
            .bind(&unsupported.id)
            .execute(&pool)
            .await
            .unwrap();

        let sweep = refresh_request(&pool, None, true, false).await;
        assert_eq!(sweep["completed"], true);
        assert_eq!(sweep["changed"], false);
        let skipped = sweep["skipped"].as_array().unwrap();
        let reasons: Vec<(String, String)> = skipped
            .iter()
            .map(|entry| {
                (
                    entry["provider"].as_str().unwrap_or_default().to_string(),
                    entry["reason"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect();
        assert!(reasons.contains(&(disabled.id.clone(), "disabled".into())));
        assert!(reasons.contains(&(missing_key.id.clone(), "auth_unavailable".into())));
        assert!(reasons.contains(&(unsupported.id.clone(), "no_model_list".into())));
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 0);

        let auth_error = refresh_provider(&pool, &missing_key.id, true).await;
        assert_eq!(auth_error["completed"], false);
        assert_eq!(auth_error["changed"], false);
        assert_eq!(auth_error["reason"], "auth");
        assert!(!auth_error.to_string().contains("sk-"));
        let endpoint_error = refresh_provider(&pool, &unsupported.id, true).await;
        assert_eq!(endpoint_error["completed"], false);
        assert_eq!(endpoint_error["reason"], "endpoint");
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 0);
    }

    #[tokio::test]
    async fn snapshot_cache_hits_invalidates_on_writes_and_serves_refresh_results() {
        let pool = test_pool().await;
        let (base, _, _) = spawn_models_server(
            200,
            r#"{"data":[{"id":"cached-model","display_name":"Updated Live Name","context_length":65536}]}"#,
            Duration::ZERO,
        )
        .await;
        let provider = create_provider(
            &pool,
            provider_create("Cache Provider", &base, Some("sk-cache-secret")),
            "admin",
        )
        .await
        .unwrap();
        let model = create_model(
            &pool,
            &provider.id,
            model_create("cached-model", Some("Original Name"), Some(1000), Some(100), true, None),
            "admin",
        )
        .await
        .unwrap();

        // Prove repeated reads are served from the snapshot cache.
        let mut saw_hit = false;
        for _ in 0..40 {
            let _ = list_providers(&pool, true).await.unwrap();
            if cache_has_providers(&pool, true) {
                let (hits_before, _) = cache_test_stats();
                let _ = list_providers(&pool, true).await.unwrap();
                let (hits_after, _) = cache_test_stats();
                if hits_after > hits_before {
                    saw_hit = true;
                    break;
                }
            }
            tokio::task::yield_now().await;
        }
        assert!(saw_hit, "snapshot cache should serve a hit");

        // A provider write invalidates both provider and catalog snapshots.
        let _ = list_providers(&pool, true).await.unwrap();
        let _ = catalog(&pool).await.unwrap();
        let mut patch = provider_patch();
        patch.name = Some("Cache Provider Renamed".into());
        update_provider(&pool, &provider.id, patch, "admin")
            .await
            .unwrap();
        let providers = list_providers(&pool, true).await.unwrap();
        assert_eq!(
            find_provider(&providers, &provider.id).name,
            "Cache Provider Renamed"
        );
        let catalog_after = catalog(&pool).await.unwrap();
        assert_eq!(catalog_after.providers[0].name, "Cache Provider Renamed");

        // Manual model update invalidates catalog and provider snapshots too.
        let mut model_patch = model_patch();
        model_patch.max_tokens = Some(2048);
        update_model(&pool, &model.id, model_patch, "admin")
            .await
            .unwrap();
        let providers = list_providers(&pool, true).await.unwrap();
        assert_eq!(
            find_provider(&providers, &provider.id).models[0].max_tokens,
            Some(2048)
        );

        // An explicit refresh producing changes invalidates the old snapshot.
        let refreshed = refresh_provider(&pool, &provider.id, true).await;
        assert_eq!(refreshed["completed"], true);
        assert_eq!(refreshed["changed"], true);
        let providers = list_providers(&pool, true).await.unwrap();
        let stored = &find_provider(&providers, &provider.id).models[0];
        assert_eq!(stored.name.as_deref(), Some("Updated Live Name"));
        assert_eq!(stored.context_window, Some(65536));
        let catalog_latest = catalog(&pool).await.unwrap();
        assert_eq!(
            catalog_latest.providers[0].models[0].name.as_deref(),
            Some("Updated Live Name")
        );
    }

    #[tokio::test]
    async fn snapshot_cache_is_isolated_per_pool() {
        let pool_a = test_pool().await;
        let pool_b = test_pool().await;
        let provider_a = create_provider(
            &pool_a,
            provider_create("Pool A Provider", "https://pool-a.example/v1", Some("sk-a")),
            "admin",
        )
        .await
        .unwrap();
        create_model(
            &pool_a,
            &provider_a.id,
            model_create("model-a", Some("A"), Some(1000), Some(100), true, None),
            "admin",
        )
        .await
        .unwrap();
        let provider_b = create_provider(
            &pool_b,
            provider_create("Pool B Provider", "https://pool-b.example/v1", Some("sk-b")),
            "admin",
        )
        .await
        .unwrap();
        create_model(
            &pool_b,
            &provider_b.id,
            model_create("model-b", Some("B"), Some(2000), Some(200), true, None),
            "admin",
        )
        .await
        .unwrap();

        for _ in 0..3 {
            let providers_a = list_providers(&pool_a, true).await.unwrap();
            let providers_b = list_providers(&pool_b, true).await.unwrap();
            assert_eq!(providers_a.len(), 1);
            assert_eq!(providers_a[0].name, "Pool A Provider");
            assert_eq!(providers_a[0].models[0].model_id, "model-a");
            assert_eq!(providers_b.len(), 1);
            assert_eq!(providers_b[0].name, "Pool B Provider");
            assert_eq!(providers_b[0].models[0].model_id, "model-b");

            let catalog_a = catalog(&pool_a).await.unwrap();
            let catalog_b = catalog(&pool_b).await.unwrap();
            assert_eq!(catalog_a.providers[0].name, "Pool A Provider");
            assert_eq!(catalog_a.providers[0].models[0].model_id, "model-a");
            assert_eq!(catalog_b.providers[0].name, "Pool B Provider");
            assert_eq!(catalog_b.providers[0].models[0].model_id, "model-b");
        }
    }

    async fn call_app(
        app: &Router,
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

    #[tokio::test]
    async fn refresh_route_requires_admin_and_does_not_leak_keys() {
        let pool = test_pool().await;
        let key = "sk-route-secret-key-999";
        let (base, _, _) = spawn_models_server(
            500,
            format!(r#"{{"error":"invalid key {key}"}}"#),
            Duration::ZERO,
        )
        .await;
        let provider = create_provider(
            &pool,
            provider_create("Route Provider", &base, Some(key)),
            "admin",
        )
        .await
        .unwrap();
        let app = Router::new().nest(
            "/api/llm",
            crate::llm::router().with_state(LlmState::with_new_oauth(pool.clone())),
        );
        let admin = crate::auth::test_access_token("admin-user", "admin");
        let user = crate::auth::test_access_token("regular-user", "user");
        let request_body = json!({ "provider": provider.id });

        let (status, _) =
            call_app(&app, "POST", "/api/llm/models/refresh", None, Some(request_body.clone()))
                .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call_app(
            &app,
            "POST",
            "/api/llm/models/refresh",
            Some(&user),
            Some(request_body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, body) = call_app(
            &app,
            "POST",
            "/api/llm/models/refresh",
            Some(&admin),
            Some(request_body),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["completed"], false);
        assert_eq!(body["changed"], false);
        assert_eq!(body["reason"], "provider");
        assert!(!body.to_string().contains(key));
        assert!(!body["providerError"].as_str().unwrap_or("").contains(key));

        let providers = list_providers(&pool, true).await.unwrap();
        let serialized = serde_json::to_string(&providers).unwrap();
        assert!(!serialized.contains(key));
    }

    #[test]
    fn refresh_failure_sanitizes_secrets() {
        let key = "sk-very-secret-value";
        let message = format!("upstream rejected Authorization: Bearer {key}");
        let sanitized = sanitize_error_message(&message, &[key.to_string()]);
        assert!(!sanitized.contains(key));
    }
}
