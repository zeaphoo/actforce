//! 关窗即退出：有会话在跑时先确认。
//!
//! 主窗口没有任何 Tauri 能力（见 `capabilities/default.json`），所以确认框由
//! 壳自己弹系统原生对话框，而不是让页面用 `beforeunload` 兜底。子进程清理复用
//! [`Supervisor::shutdown`]：SIGTERM 整个进程组，宽限期后 SIGKILL。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tauri::{AppHandle, ExitRequestApi, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

use crate::http;
use crate::i18n::Lang;
use crate::supervisor::Supervisor;
use crate::window::MAIN;

/// 一次只问一次：重复点关闭/多次触发退出不会叠出多个对话框。
static CONFIRMING: AtomicBool = AtomicBool::new(false);

/// `GET /api/desktop/running` 的内容。服务不可达时按“没有在跑”处理：
/// 子进程已经死了，没有什么可保护的。`lang` 是页面自己上报的界面语言，用于
/// 让确认框跟界面一致而不是跟系统语言一致。
struct RunningState {
    sessions: Vec<String>,
    lang: Option<Lang>,
}

fn running_state(port: u16) -> RunningState {
    let Some(body) = http::get_body(port, "/api/desktop/running") else {
        return RunningState {
            sessions: Vec::new(),
            lang: None,
        };
    };
    parse_running(&body)
}

fn parse_running(body: &str) -> RunningState {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return RunningState {
            sessions: Vec::new(),
            lang: None,
        };
    };
    let sessions = value
        .get("sessions")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let lang = value
        .get("lang")
        .and_then(serde_json::Value::as_str)
        .map(|tag| Lang::parse(Some(tag)));
    RunningState { sessions, lang }
}

/// 用户要求退出（关窗、splash 的退出按钮）：有会话在跑就先确认，否则直接清理退出。
///
/// 对话框自己会投递回主线程并异步回调；结论回到这里时再起一个线程做清理，
/// 避免阻塞事件循环。
pub fn request_quit(app: &AppHandle, supervisor: &Arc<Supervisor>) {
    if CONFIRMING.swap(true, Ordering::SeqCst) {
        return;
    }
    let system_lang = supervisor.lang();
    let handle = app.clone();
    let supervisor = Arc::clone(supervisor);
    std::thread::spawn(move || {
        // 够不到后端（远程/https dev URL）时没有可保护的东西。
        let running = supervisor
            .api_port()
            .map(running_state)
            .unwrap_or(RunningState {
                sessions: Vec::new(),
                lang: None,
            });
        if running.sessions.is_empty() {
            finish(&handle, &supervisor);
            return;
        }
        let lang = running.lang.unwrap_or(system_lang);
        let quit_handle = handle.clone();
        let quit_supervisor = Arc::clone(&supervisor);
        handle
            .dialog()
            .message(lang.quit_message(running.sessions.len()))
            .title(lang.quit_title())
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                lang.quit().to_string(),
                lang.cancel().to_string(),
            ))
            .show(move |confirmed| {
                CONFIRMING.store(false, Ordering::SeqCst);
                if confirmed {
                    finish(&quit_handle, &quit_supervisor);
                }
            });
    });
}

/// 清理子进程树后退出。清理最多要几秒（等 SIGTERM 的宽限期）。
fn finish(app: &AppHandle, supervisor: &Arc<Supervisor>) {
    let handle = app.clone();
    let supervisor = Arc::clone(supervisor);
    std::thread::spawn(move || {
        supervisor.shutdown();
        handle.exit(0);
    });
}

/// 平台发起的退出（macOS Cmd+Q、注销/关机）：没有窗口可拦，只能拦事件。
///
/// - 服务在跑且主窗口在：先确认，再决定放行还是留在原地。
/// - 服务在跑但主窗口不在：主窗口正在被重建（启动/失败页切换），静默拦下。
/// - 其余（启动中、失败页）：放行，`RunEvent::Exit` 仍会清理子进程。
pub fn on_exit_requested(app: &AppHandle, api: &ExitRequestApi) {
    let Some(supervisor) = app.try_state::<Arc<Supervisor>>() else {
        return;
    };
    if !supervisor.running() {
        return;
    }
    api.prevent_exit();
    if app.get_webview_window(MAIN).is_some() {
        request_quit(app, &supervisor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_running_sessions_leniently() {
        let running = parse_running(r#"{"sessions":["a","b"],"lang":"zh-CN"}"#);
        assert_eq!(running.sessions, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(running.lang, Some(Lang::ZhCn));
        assert!(parse_running(r#"{"sessions":[]}"#).sessions.is_empty());
        assert!(parse_running(r#"{"sessions":null}"#).sessions.is_empty());
        assert!(parse_running(r#"{"sessions":[1,null]}"#)
            .sessions
            .is_empty());
        assert!(parse_running("not json").sessions.is_empty());
        assert!(parse_running("").sessions.is_empty());
    }

    #[test]
    fn an_unknown_language_falls_back_to_the_shell_language() {
        let running = parse_running(r#"{"sessions":["a"],"lang":"de-DE"}"#);
        assert_eq!(running.lang, Some(Lang::En));
        let running = parse_running(r#"{"sessions":["a"]}"#);
        assert_eq!(running.lang, None);
    }
}
