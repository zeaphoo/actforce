//! 桌面壳用的两个回环端点：渲染器心跳与“还有哪些会话在跑”。
//!
//! 桌面壳注入的一小段脚本在页面主线程上每秒 `POST /api/desktop/alive`。主线程被
//! 死循环占住时心跳停止，即使服务端和原生窗口都还活着、也没有 JS 异常可上报；
//! `app/src/watchdog.rs` 轮询 GET 形式，超时后重建主窗口。
//!
//! 两个端点都是公开的（不加鉴权）：登录页在建立会话 cookie 之前就要能心跳，心跳
//! 本身不携带数据；退出查询只返回会话 id。心跳顺带上报页面语言（`actforce-lang`
//! 或 `<html lang>`），壳用它本地化自己的关窗确认框——该值只用于挑一条内置文案。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::agent_runtime::AgentRegistry;

#[derive(Clone)]
pub struct DesktopState {
    pub beats: Beats,
    pub registry: Arc<AgentRegistry>,
}

const DEFAULT_CLIENT: &str = "main";
const MAX_CLIENT_LEN: usize = 64;
/// BCP-47 标签都很短；超过这个长度不可能是我们要的 locale。
const MAX_LANG_LEN: usize = 35;
/// 只有桌面页会心跳；用小表限制，免得任意调用者把内存涨上去。
const MAX_CLIENTS: usize = 16;

/// 一次心跳：到达时间，以及那个页面的界面语言。
#[derive(Debug, Clone)]
pub struct Beat {
    pub at: Instant,
    pub lang: Option<String>,
}

/// 各 webview 的最近心跳（label → 心跳）。
pub type Beats = Arc<Mutex<HashMap<String, Beat>>>;

pub fn new_beats() -> Beats {
    Arc::new(Mutex::new(HashMap::new()))
}

#[derive(Debug, Deserialize, Default)]
pub struct AliveQuery {
    client: Option<String>,
    /// 页面的界面语言（`localStorage["actforce-lang"]`，没有则用 `<html lang>`）。
    lang: Option<String>,
}

fn client_name(query: &AliveQuery) -> Result<String, Response> {
    let client = query.client.as_deref().unwrap_or(DEFAULT_CLIENT).trim();
    if client.is_empty() || client.len() > MAX_CLIENT_LEN {
        return Err(bad_request("client must be 1-64 characters"));
    }
    Ok(client.to_string())
}

fn no_store(body: serde_json::Value) -> Response {
    (
        [(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        )],
        Json(body),
    )
        .into_response()
}

fn bad_request(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        [(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        )],
        Json(json!({ "error": message })),
    )
        .into_response()
}

/// `POST /api/desktop/alive?client=main`：记一次渲染器心跳。
pub async fn beat(State(state): State<DesktopState>, Query(query): Query<AliveQuery>) -> Response {
    let client = match client_name(&query) {
        Ok(client) => client,
        Err(response) => return response,
    };
    {
        let mut beats = state.beats.lock().unwrap_or_else(|p| p.into_inner());
        if beats.len() >= MAX_CLIENTS && !beats.contains_key(&client) {
            beats.clear();
        }
        beats.insert(
            client,
            Beat {
                at: Instant::now(),
                lang: lang_tag(query.lang.as_deref()),
            },
        );
    }
    no_store(json!({ "ok": true }))
}

/// `GET /api/desktop/alive?client=main`：渲染器多久之前心跳过。
pub async fn status(
    State(state): State<DesktopState>,
    Query(query): Query<AliveQuery>,
) -> Response {
    let client = match client_name(&query) {
        Ok(client) => client,
        Err(response) => return response,
    };
    let age_ms = state
        .beats
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&client)
        .map(|beat| beat.at.elapsed().as_millis() as u64);
    no_store(json!({
        "client": client,
        "alive": age_ms.is_some(),
        "ageMs": age_ms,
    }))
}

/// `GET /api/desktop/running`：桌面壳在关窗/退出前询问还有哪些会话在跑。
///
/// 响应里只有会话 id，不含标题、提示词或路径。`lang` 是主窗口最近上报的语言，
/// 壳据此本地化关窗确认框（用户可能在界面里改过语言）。
pub async fn running(State(state): State<DesktopState>) -> Response {
    let mut sessions = state.registry.running_ids();
    sessions.sort();
    sessions.dedup();
    let lang = state
        .beats
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(DEFAULT_CLIENT)
        .and_then(|beat| beat.lang.clone());
    no_store(json!({ "sessions": sessions, "lang": lang }))
}

/// 只接受像样的 BCP-47 标签；其余一律忽略（壳会回落到系统语言）。
fn lang_tag(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    if value.is_empty() || value.len() > MAX_LANG_LEN {
        return None;
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    Some(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_tags_are_validated() {
        assert_eq!(lang_tag(Some("zh-CN")), Some("zh-CN".to_string()));
        assert_eq!(lang_tag(Some(" en ")), Some("en".to_string()));
        assert_eq!(lang_tag(Some("<script>")), None);
        assert_eq!(lang_tag(Some("")), None);
        assert_eq!(lang_tag(None), None);
        assert_eq!(lang_tag(Some(&"x".repeat(MAX_LANG_LEN + 1))), None);
    }
}
