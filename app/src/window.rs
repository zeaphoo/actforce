//! 窗口编排：内置 splash、主窗口、状态注入、Dock 行为与提示窗口。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tauri::webview::{NewWindowFeatures, NewWindowResponse, PageLoadEvent};
use tauri::{
    AppHandle, LogicalSize, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
    Wry,
};

use crate::i18n::Lang;
use crate::supervisor::{FailureKind, StatusView, Supervisor};

/// 所有壳窗口的标题（品牌名不翻译）。
pub const WINDOW_TITLE: &str = "元力场 ActForce";

pub const SPLASH: &str = "splash";
pub const MAIN: &str = "main";
pub const NOTICE: &str = "notice";
pub const SPLASH_SIZE: (f64, f64) = (520.0, 400.0);
pub const MAIN_SIZE: (f64, f64) = (1280.0, 840.0);
pub const MIN_MAIN_SIZE: (f64, f64) = (900.0, 600.0);

/// Unique labels for windows opened by `window.open`.
static POPUP_SEQ: AtomicUsize = AtomicUsize::new(0);

/// 注入到 ActForce 页面的只读桌面标记。不包含任何 Tauri command 能力。
///
/// 同时装入渲染器心跳：它在页面的主线程上每秒跑一次，主线程一旦被死循环占住
/// 心跳就停，`watchdog` 据此重建卡死的主窗口。心跳顺带上报界面语言（页面自己
/// 保存的 `actforce-lang`，没有则用 `<html lang>`），壳用它本地化自己的关窗确认
/// 框；只在同一个 origin 内读 localStorage，不涉及任何权限。
fn marker_script(client: &str) -> String {
    format!(
        r#"(function(){{var m={{version:1,desktop:true,platform:"{platform}",shell:"tauri",debug:{debug}}};try{{Object.defineProperty(window,"__ACTFORCE_DESKTOP__",{{value:Object.freeze(m),writable:false,configurable:false}});}}catch(e){{window.__ACTFORCE_DESKTOP__=Object.freeze(m);}}var lang=function(){{try{{var v=localStorage.getItem("actforce-lang");if(v==="zh")return "zh-CN";if(v==="en")return "en";}}catch(e){{}}try{{var t=document.documentElement&&document.documentElement.lang;if(t)return t;}}catch(e){{}}return (navigator.language||"");}};var beat=function(){{try{{fetch("/api/desktop/alive?client={client}&lang="+encodeURIComponent(lang()),{{method:"POST",cache:"no-store",keepalive:true}}).catch(function(){{}});}}catch(e){{}}}};beat();setInterval(beat,1000);}})();"#,
        platform = std::env::consts::OS,
        debug = cfg!(debug_assertions),
        client = client,
    )
}

pub fn ensure_splash(app: &AppHandle, supervisor: &Arc<Supervisor>) {
    if let Some(window) = app.get_webview_window(SPLASH) {
        let _ = window.show();
        let _ = window.set_focus();
        supervisor.apply_status_to(&window);
        return;
    }

    let sup = Arc::clone(supervisor);
    let Ok(window) = WebviewWindowBuilder::new(app, SPLASH, WebviewUrl::App("index.html".into()))
        .title(WINDOW_TITLE)
        .inner_size(SPLASH_SIZE.0, SPLASH_SIZE.1)
        .resizable(false)
        .center()
        .on_page_load(move |window, _payload| sup.apply_status_to(&window))
        .build()
    else {
        return;
    };
    let _ = window.set_size(LogicalSize::new(SPLASH_SIZE.0, SPLASH_SIZE.1));
    let _ = window.center();
    supervisor.apply_status_to(&window);
}

pub fn open_main(app: &AppHandle, supervisor: &Arc<Supervisor>, target: &str) {
    if let Some(window) = app.get_webview_window(MAIN) {
        bring_to_front(&window);
        return;
    }

    let lang = supervisor.lang();
    let Ok(url) = target.parse::<tauri::Url>() else {
        supervisor.fail(
            app,
            FailureKind::LoadTimeout,
            lang.invalid_console_url(target),
        );
        return;
    };

    let sup = Arc::clone(supervisor);
    let popup_app = app.clone();
    let popup_origin = url.clone();
    let built = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::External(url))
        .title(WINDOW_TITLE)
        .inner_size(MAIN_SIZE.0, MAIN_SIZE.1)
        .min_inner_size(MIN_MAIN_SIZE.0, MIN_MAIN_SIZE.1)
        .visible(false)
        .center()
        .initialization_script(marker_script(MAIN))
        .on_new_window(move |url, features| {
            handle_new_window(&popup_app, &popup_origin, url, features)
        })
        .on_page_load(move |window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                sup.mark_main_ready();
                let _ = window.show();
                let _ = window.set_focus();
                if let Some(splash) = window.app_handle().get_webview_window(SPLASH) {
                    let _ = splash.close();
                }
            }
        })
        .build();

    let window = match built {
        Ok(window) => window,
        Err(error) => {
            supervisor.fail(
                app,
                FailureKind::LoadTimeout,
                lang.main_window_failed(&error.to_string()),
            );
            return;
        }
    };
    let _ = window.set_size(LogicalSize::new(MAIN_SIZE.0, MAIN_SIZE.1));
    let _ = window.center();
    install_close_guard(&window, supervisor);

    let sup = Arc::clone(supervisor);
    let handle = app.clone();
    let log_path = supervisor.log_path();
    let remaining = supervisor.startup_remaining();
    std::thread::spawn(move || {
        if !remaining.is_zero() {
            std::thread::sleep(remaining);
        }
        if !sup.main_ready() {
            sup.fail(
                &handle,
                FailureKind::LoadTimeout,
                lang.main_window_timeout(
                    remaining.as_secs().max(1),
                    &log_path.display().to_string(),
                ),
            );
        }
    });
}

/// Create a native window for same-origin `window.open` requests. External
/// links go to the system browser; they never get a Tauri webview.
fn handle_new_window(
    app: &AppHandle,
    origin: &tauri::Url,
    url: tauri::Url,
    features: NewWindowFeatures,
) -> NewWindowResponse<Wry> {
    if url.origin() == origin.origin() {
        let label = format!(
            "actforce-window-{}",
            POPUP_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let nested_app = app.clone();
        let nested_origin = origin.clone();
        let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url))
            .title(WINDOW_TITLE)
            .inner_size(1200.0, 800.0)
            .window_features(features)
            .initialization_script(marker_script(&label))
            .on_document_title_changed(|window, title| {
                let _ = window.set_title(&title);
            })
            .on_new_window(move |url, features| {
                handle_new_window(&nested_app, &nested_origin, url, features)
            });
        match builder.build() {
            Ok(window) => NewWindowResponse::Create { window },
            Err(error) => {
                eprintln!("创建新窗口失败：{error}");
                NewWindowResponse::Deny
            }
        }
    } else {
        open_external(&url);
        NewWindowResponse::Deny
    }
}

fn open_external(url: &tauri::Url) {
    if !matches!(url.scheme(), "http" | "https" | "mailto") {
        return;
    }
    #[cfg(target_os = "macos")]
    let command = {
        let mut command = std::process::Command::new("open");
        command.arg(url.as_str());
        command
    };
    #[cfg(windows)]
    let command = {
        let mut command = std::process::Command::new("cmd");
        command.arg("/C").arg("start").arg("").arg(url.as_str());
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url.as_str());
        command
    };
    let _ = spawn_and_reap(command);
}

/// Spawn a short-lived launcher (`open`, `xdg-open`, …) and reap it on a
/// background thread. Dropping a `std::process::Child` without `wait()` leaves
/// a zombie entry in the process table until the shell exits.
pub(crate) fn spawn_and_reap(mut command: std::process::Command) -> std::io::Result<()> {
    let mut child = command.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// 主窗口的关闭按钮就是“退出”：有会话在跑时先确认，取消则窗口原样保留。
///
/// 只装在主窗口上；弹窗、splash 的关闭走默认路径。壳自己的拆窗（失败清理、
/// 重启）用 `destroy()`，不会触发这里。
fn install_close_guard(window: &WebviewWindow, supervisor: &Arc<Supervisor>) {
    let app = window.app_handle().clone();
    let supervisor = Arc::clone(supervisor);
    window.on_window_event(move |event| {
        let WindowEvent::CloseRequested { api, .. } = event else {
            return;
        };
        // 服务在跑才需要保护；启动中/失败页关窗就是直接退出。
        if !supervisor.running() || supervisor.is_quitting() {
            return;
        }
        api.prevent_close();
        crate::quit::request_quit(&app, &supervisor);
    });
}

/// Close every console window (main and popups) but keep splash/notice.
pub fn close_console_windows(app: &AppHandle) {
    for (label, window) in app.webview_windows() {
        if label != SPLASH && label != NOTICE {
            // destroy 而不是 close：不受关窗确认拦截，也不会发出 CloseRequested。
            let _ = window.destroy();
        }
    }
}

pub fn bring_to_front(window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let _ = window.unminimize();
    }
    let _ = window.show();
    let _ = window.set_focus();
}

pub fn inject_status_to_splash(app: &AppHandle, supervisor: &Arc<Supervisor>) {
    if let Some(window) = app.get_webview_window(SPLASH) {
        supervisor.apply_status_to(&window);
    }
}

pub fn inject_status(window: &WebviewWindow, view: &StatusView, lang: Lang) {
    let status = json_string(&view.status);
    let hint = json_option(&view.hint);
    let detail = json_option(&view.detail);
    let log_path = json_option(&view.log_path);
    let strings = status_strings(lang);
    let _ = window.eval(format!(
        "{strings}window.actforceSetStatus && window.actforceSetStatus({status}, {hint}, {detail}, {}, {log_path});",
        if view.failed { "true" } else { "false" },
    ));
}

/// Rust 侧按语言推按钮文案；页面只负责套用，未知语言保持英文默认值。
fn status_strings(lang: Lang) -> String {
    format!(
        "window.actforceSetStrings && window.actforceSetStrings({{retry:{},credentials:{},openLog:{},quit:{},logPrefix:{}}});",
        json_string(lang.retry()),
        json_string(lang.credentials()),
        json_string(lang.open_log()),
        json_string(lang.quit()),
        json_string(lang.log_label()),
    )
}

/// 偏好类操作失败时的可见提示：复用 splash 页，不引入对话框依赖。
pub fn show_notice(app: &AppHandle, lang: Lang, title: &str, detail: &str) {
    let view = StatusView {
        status: title.to_string(),
        hint: None,
        detail: Some(detail.to_string()),
        failed: false,
        log_path: None,
    };

    if let Some(window) = app.get_webview_window(NOTICE) {
        let _ = window.show();
        let _ = window.set_focus();
        inject_status(&window, &view, lang);
        return;
    }

    let title_for_load = title.to_string();
    let detail_for_load = detail.to_string();
    let Ok(window) = WebviewWindowBuilder::new(app, NOTICE, WebviewUrl::App("index.html".into()))
        .title(WINDOW_TITLE)
        .inner_size(SPLASH_SIZE.0, SPLASH_SIZE.1)
        .resizable(false)
        .center()
        .on_page_load(move |window, _payload| {
            inject_status(
                &window,
                &StatusView {
                    status: title_for_load.clone(),
                    hint: None,
                    detail: Some(detail_for_load.clone()),
                    failed: false,
                    log_path: None,
                },
                lang,
            );
        })
        .build()
    else {
        return;
    };
    let _ = window.set_size(LogicalSize::new(SPLASH_SIZE.0, SPLASH_SIZE.1));
    let _ = window.center();
    inject_status(&window, &view, lang);
}

pub fn show_fatal(app: &AppHandle, lang: Lang, message: &str) {
    let view = StatusView {
        status: lang.fatal_title().to_string(),
        hint: None,
        detail: Some(message.to_string()),
        failed: true,
        log_path: None,
    };
    let for_load = view.clone();
    let Ok(window) = WebviewWindowBuilder::new(app, SPLASH, WebviewUrl::App("index.html".into()))
        .title(WINDOW_TITLE)
        .inner_size(SPLASH_SIZE.0, SPLASH_SIZE.1)
        .resizable(false)
        .center()
        .on_page_load(move |window, _payload| inject_status(&window, &for_load, lang))
        .build()
    else {
        return;
    };
    let _ = window.set_size(LogicalSize::new(SPLASH_SIZE.0, SPLASH_SIZE.1));
    let _ = window.center();
    inject_status(&window, &view, lang);
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

fn json_option(value: &Option<String>) -> String {
    match value {
        Some(value) => serde_json::to_string(value).unwrap_or_else(|_| "null".to_string()),
        None => "null".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_script_exposes_desktop_flag() {
        let script = marker_script(MAIN);
        assert!(script.contains("__ACTFORCE_DESKTOP__"));
        assert!(script.contains("shell:\"tauri\""));
    }
}
