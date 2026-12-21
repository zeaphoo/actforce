//! Subagent profile/settings management routes mounted under
//! `/api/agent/subagents/*` (single-user local API, same auth rules as
//! `/api/agent/*`).

use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::agent_features::subagents::{self, SubagentProfile};
use crate::chat_api::{error_response, ChatApiState};

pub fn router() -> Router<ChatApiState> {
    Router::new()
        .route("/profiles", get(list_profiles).post(save_profile))
        .route(
            "/profiles/{name}",
            patch(toggle_profile).delete(delete_profile),
        )
        .route("/profiles/{name}/validate", post(validate_profile))
        .route("/settings", get(get_settings).post(update_settings))
}

fn no_store_json(value: Value) -> Response {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(value),
    )
        .into_response()
}

fn agent_dir(state: &ChatApiState) -> PathBuf {
    crate::agent_features::agent_dir_for_registry(&state.registry)
}

fn state_json(agent_dir: &Path) -> Value {
    let profiles: Vec<Value> = subagents::list_profiles(agent_dir)
        .iter()
        .map(subagents::profile_json)
        .collect();
    json!({
        "profiles": profiles,
        "builtInEnabled": subagents::builtins_enabled(agent_dir),
        "maxConcurrent": subagents::max_concurrent(agent_dir),
        "defaultMaxConcurrent": subagents::DEFAULT_MAX_CONCURRENT,
        "maxMaxConcurrent": subagents::MAX_MAX_CONCURRENT,
    })
}

fn saved_profile_json(profile: &SubagentProfile) -> Value {
    let value = subagents::profile_json(profile);
    let mut object = value.as_object().cloned().unwrap_or_default();
    object.insert("success".into(), json!(true));
    object.insert("profile".into(), value);
    Value::Object(object)
}

fn parse_profile_body(body: Value) -> Result<SubagentProfile, String> {
    let raw = body
        .get("profile")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or(body);
    serde_json::from_value::<SubagentProfile>(raw)
        .map_err(|error| format!("invalid profile payload: {error}"))
}

async fn list_profiles(State(state): State<ChatApiState>) -> Response {
    let dir = agent_dir(&state);
    match tokio::task::spawn_blocking(move || state_json(&dir)).await {
        Ok(value) => no_store_json(value),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

async fn save_profile(State(state): State<ChatApiState>, Json(body): Json<Value>) -> Response {
    let dir = agent_dir(&state);
    let result = tokio::task::spawn_blocking(move || -> Result<SubagentProfile, String> {
        let profile = parse_profile_body(body)?;
        subagents::save_profile(&dir, profile).map_err(|error| error.to_string())
    })
    .await;
    match result {
        Ok(Ok(saved)) => no_store_json(saved_profile_json(&saved)),
        Ok(Err(message)) => {
            error_response(StatusCode::BAD_REQUEST, "invalid_profile", message)
        }
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

async fn validate_profile(
    State(state): State<ChatApiState>,
    Json(body): Json<Value>,
) -> Response {
    let result = tokio::task::spawn_blocking(move || -> Result<SubagentProfile, String> {
        let profile = parse_profile_body(body)?;
        subagents::validate_profile(&profile).map_err(|error| error.to_string())?;
        Ok(profile)
    })
    .await;
    match result {
        Ok(Ok(profile)) => no_store_json(json!({
            "valid": true,
            "name": profile.name.trim(),
            "resolvedTools": profile.resolved_tools(),
        })),
        Ok(Err(message)) => {
            error_response(StatusCode::BAD_REQUEST, "invalid_profile", message)
        }
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

fn parse_enabled_action(body: &Value) -> Result<bool, String> {
    if let Some(enabled) = body.get("enabled").and_then(Value::as_bool) {
        return Ok(enabled);
    }
    match body.get("action").and_then(Value::as_str) {
        Some("enable") => Ok(true),
        Some("disable") => Ok(false),
        _ => Err("enabled (boolean) is required".to_string()),
    }
}

async fn toggle_profile(
    State(state): State<ChatApiState>,
    AxumPath(name): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let enabled = match parse_enabled_action(&body) {
        Ok(enabled) => enabled,
        Err(message) => {
            return error_response(StatusCode::BAD_REQUEST, "invalid_argument", message)
        }
    };
    let dir = agent_dir(&state);
    let result = tokio::task::spawn_blocking(move || -> Result<SubagentProfile, (StatusCode, String)> {
        subagents::set_profile_enabled(&dir, &name, enabled)
            .map_err(|error| (StatusCode::BAD_REQUEST, error.to_string()))?;
        subagents::get_profile(&dir, &name)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Agent profile not found: {name}")))
    })
    .await;
    match result {
        Ok(Ok(profile)) => no_store_json(saved_profile_json(&profile)),
        Ok(Err((status, message))) => {
            let code = if status == StatusCode::NOT_FOUND {
                "profile_not_found"
            } else {
                "invalid_argument"
            };
            error_response(status, code, message)
        }
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

async fn delete_profile(
    State(state): State<ChatApiState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let dir = agent_dir(&state);
    let result = tokio::task::spawn_blocking(move || -> Result<bool, String> {
        subagents::delete_profile(&dir, &name).map_err(|error| error.to_string())
    })
    .await;
    match result {
        Ok(Ok(deleted)) => no_store_json(json!({"success": true, "deleted": deleted})),
        Ok(Err(message)) => {
            error_response(StatusCode::BAD_REQUEST, "invalid_argument", message)
        }
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

async fn get_settings(State(state): State<ChatApiState>) -> Response {
    list_profiles(State(state)).await
}

async fn update_settings(State(state): State<ChatApiState>, Json(body): Json<Value>) -> Response {
    let Some(object) = body.as_object() else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "body must be a JSON object",
        );
    };
    let max_concurrent = match object.get("maxConcurrent") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_u64() {
            Some(value) if (1..=subagents::MAX_MAX_CONCURRENT as u64).contains(&value) => {
                Some(value as u32)
            }
            _ => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    format!(
                        "maxConcurrent must be an integer between 1 and {}",
                        subagents::MAX_MAX_CONCURRENT
                    ),
                )
            }
        },
    };
    let builtin_enabled = object
        .get("builtInEnabled")
        .or_else(|| object.get("builtinEnabled"));
    if builtin_enabled.is_some_and(|value| !value.is_boolean() && !value.is_null()) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "builtInEnabled must be a boolean",
        );
    }
    let builtin_enabled = builtin_enabled.and_then(Value::as_bool);
    let dir = agent_dir(&state);
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        if let Some(value) = max_concurrent {
            subagents::set_max_concurrent(&dir, value).map_err(|error| error.to_string())?;
        }
        if let Some(enabled) = builtin_enabled {
            subagents::set_builtin_enabled(&dir, enabled).map_err(|error| error.to_string())?;
        }
        Ok(state_json(&dir))
    })
    .await;
    match result {
        Ok(Ok(value)) => no_store_json(value),
        Ok(Err(message)) => {
            error_response(StatusCode::BAD_REQUEST, "invalid_argument", message)
        }
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

#[allow(dead_code)]
fn _object_helper() -> Map<String, Value> {
    Map::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::SessionConfig;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    async fn state() -> (ChatApiState, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let config = SessionConfig::new(
            temp.path().join("agent").join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry =
            crate::agent_runtime::AgentRegistry::new(config.clone(), pool.clone(), Vec::new());
        let state = ChatApiState::new(pool, config, registry);
        (state, temp)
    }

    fn app(state: ChatApiState) -> Router {
        Router::new().nest(
            "/api/agent",
            crate::agent_routes::router().with_state(state),
        )
    }

    async fn call(
        app: &Router,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let request = match body {
            Some(body) => Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            None => Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        };
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }

    #[tokio::test]
    async fn profile_crud_validation_and_builtin_toggles() {
        let (state, _temp) = state().await;
        let api = app(state);

        let (status, initial) = call(&api, Method::GET, "/api/agent/subagents/profiles", None).await;
        assert_eq!(status, StatusCode::OK, "{initial}");
        assert_eq!(initial["builtInEnabled"], true);
        assert_eq!(initial["maxConcurrent"], 10);
        let names: Vec<&str> = initial["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|profile| profile["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["general", "explore", "plan"]);
        assert_eq!(initial["profiles"][1]["scope"], "builtin");
        assert_eq!(
            initial["profiles"][1]["resolvedTools"],
            json!(["read", "grep", "find", "ls"])
        );

        // Invalid payload and validation failure return JSON 400 errors.
        let (status, invalid) = call(
            &api,
            Method::POST,
            "/api/agent/subagents/profiles",
            Some(json!({"name": "bad name", "systemPrompt": "x"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
        assert_eq!(invalid["code"], "invalid_profile");
        assert!(invalid["message"].as_str().unwrap().contains("letters"));

        let (status, validation) = call(
            &api,
            Method::POST,
            "/api/agent/subagents/profiles/review/validate",
            Some(json!({"name": "review", "thinking": "ultra"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{validation}");
        assert_eq!(validation["code"], "invalid_profile");

        // Create + update custom profile.
        let (status, created) = call(
            &api,
            Method::POST,
            "/api/agent/subagents/profiles",
            Some(json!({
                "name": "review",
                "displayName": "Reviewer",
                "description": "Reviews code",
                "systemPrompt": "Review carefully",
                "tools": ["read", "grep", "bash"],
                "disallowedTools": ["bash"],
                "thinking": "high",
                "model": "provider/model",
                "maxTurns": 5,
                "enabled": true
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["success"], true);
        assert_eq!(created["profile"]["name"], "review");
        assert_eq!(created["profile"]["scope"], "custom");
        assert_eq!(created["profile"]["resolvedTools"], json!(["read", "grep"]));
        assert_eq!(created["profile"]["displayName"], "Reviewer");

        let (status, updated) = call(
            &api,
            Method::POST,
            "/api/agent/subagents/profiles",
            Some(json!({
                "name": "review",
                "description": "Updated",
                "tools": ["read"],
                "enabled": false
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["profile"]["description"], "Updated");
        assert_eq!(updated["profile"]["enabled"], false);

        let (status, list) = call(&api, Method::GET, "/api/agent/subagents/profiles", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["profiles"].as_array().unwrap().len(), 4);

        // Builtins can be toggled but not deleted.
        let (status, toggled) = call(
            &api,
            Method::PATCH,
            "/api/agent/subagents/profiles/explore",
            Some(json!({"enabled": false})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{toggled}");
        assert_eq!(toggled["profile"]["enabled"], false);
        let (status, _) = call(
            &api,
            Method::DELETE,
            "/api/agent/subagents/profiles/explore",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Custom profiles can be deleted, then deletions are idempotent.
        let (status, deleted) = call(
            &api,
            Method::DELETE,
            "/api/agent/subagents/profiles/review",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{deleted}");
        assert_eq!(deleted["deleted"], true);
        let (status, deleted_again) = call(
            &api,
            Method::DELETE,
            "/api/agent/subagents/profiles/review",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{deleted_again}");
        assert_eq!(deleted_again["deleted"], false);

        let (status, missing) = call(
            &api,
            Method::PATCH,
            "/api/agent/subagents/profiles/missing",
            Some(json!({"enabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    }

    #[tokio::test]
    async fn settings_update_persists_concurrency_and_builtin_switch() {
        let (state, _temp) = state().await;
        let api = app(state);

        let (status, updated) = call(
            &api,
            Method::POST,
            "/api/agent/subagents/settings",
            Some(json!({"maxConcurrent": 4, "builtInEnabled": false})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["maxConcurrent"], 4);
        assert_eq!(updated["builtInEnabled"], false);
        assert!(updated["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .all(|profile| profile["enabled"] == false));

        let (status, invalid) = call(
            &api,
            Method::POST,
            "/api/agent/subagents/settings",
            Some(json!({"maxConcurrent": 99})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
        assert_eq!(invalid["code"], "invalid_argument");

        let (status, invalid) = call(
            &api,
            Method::POST,
            "/api/agent/subagents/settings",
            Some(json!({"builtInEnabled": "yes"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");

        // Re-enable builtins and verify persistence via GET.
        let (status, updated) = call(
            &api,
            Method::POST,
            "/api/agent/subagents/settings",
            Some(json!({"builtInEnabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["builtInEnabled"], true);
        assert_eq!(updated["maxConcurrent"], 4);
        assert!(updated["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .all(|profile| profile["enabled"] == true));
    }
}
