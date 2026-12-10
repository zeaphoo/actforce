//! ActForce 桌面壳入口：单实例、偏好、监督器与窗口。
//!
//! 这是一个前台应用：没有托盘图标，关闭主窗口就是退出（有会话在跑时先确认，
//! 见 `quit`）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod config;
mod desktop;
mod http;
mod i18n;
mod prefs;
mod quit;
mod supervisor;
mod watchdog;
mod window;

use std::path::Path;
use std::sync::Arc;

use tauri::Manager;
use tauri_plugin_autostart::ManagerExt;

use config::AppConfig;
use i18n::Lang;
use prefs::{LoadState, Prefs};
use supervisor::Supervisor;

fn main() {
    // WebKitGTK 2.44's DMABUF renderer can leave a fully painted page white on
    // NVIDIA/X11 sessions; its fallback renderer paints the same page. An
    // explicit user setting wins.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        // Set before GTK/WebKit or any other thread starts.
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }

    supervisor::install_signal_handlers();

    tauri::Builder::default()
        // 单实例必须最先注册：第二个实例在派生 actforce 之前退出。
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(supervisor) = app.try_state::<Arc<Supervisor>>() {
                supervisor.open_console(app);
            }
        }))
        // 只为摘掉托盘时代的遗留登录项；应用不再注册开机自启动。
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            commands::desktop_action,
            commands::read_credentials
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let lang = Lang::detect();

            let data_root = match handle.path().app_data_dir() {
                Ok(path) => path,
                Err(error) => {
                    window::show_fatal(&handle, lang, &lang.data_dir_failed(&error.to_string()));
                    return Ok(());
                }
            };
            if let Err(error) = std::fs::create_dir_all(&data_root) {
                window::show_fatal(
                    &handle,
                    lang,
                    &lang.create_data_dir_failed(
                        &data_root.display().to_string(),
                        &error.to_string(),
                    ),
                );
                return Ok(());
            }

            let loaded = Prefs::load(&data_root);
            if loaded.state != LoadState::Ok {
                if let Err(error) = loaded.prefs.save(&data_root) {
                    desktop::log(&data_root, &format!("写入桌面偏好失败：{error}"));
                }
            }

            let config = match AppConfig::resolve(&handle, &loaded.prefs, lang) {
                Ok(config) => config,
                Err(error) => {
                    window::show_fatal(&handle, lang, &error);
                    return Ok(());
                }
            };

            retire_legacy_autostart(&handle, &config.data_root);

            let resource_dir = handle.path().resource_dir().ok();
            let bin =
                config::locate_actforce(resource_dir.as_deref(), cfg!(debug_assertions), lang);

            let supervisor = Supervisor::new(config, bin, lang);
            app.manage(Arc::clone(&supervisor));

            // 看门狗需要一个能问到心跳的端口：正常是壳自己 spawn 的端口；dev URL
            // 指向本机前端开发服务器时是它的端口（Vite 代理 /api）。够不到后端时
            // （远程/https）不启用，否则每次都会“无心跳”误判成卡死。
            if let Some(port) = supervisor.api_port() {
                watchdog::start(handle.clone(), Arc::clone(&supervisor), port, data_root);
            }
            supervisor.start(&handle);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("构建 Tauri 应用失败")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested { code, api, .. } => {
                // `Some(code)` 只来自显式退出（splash 的退出、清理后的 exit(0)）。
                if code.is_none() {
                    quit::on_exit_requested(app, &api);
                }
            }
            tauri::RunEvent::Exit => {
                if let Some(supervisor) = app.try_state::<Arc<Supervisor>>() {
                    supervisor.shutdown();
                }
            }
            _ => {}
        });
}

/// 托盘菜单下线前用户可能开过“开机自启动”。前台应用不再自注册登录项，启动时
/// 把遗留项摘掉一次；`disable` 幂等，没有遗留项时是一次廉价检查。
fn retire_legacy_autostart(app: &tauri::AppHandle, data_root: &Path) {
    let launcher = app.autolaunch();
    if !launcher.is_enabled().unwrap_or(false) {
        return;
    }
    match launcher.disable() {
        Ok(()) => desktop::log(
            data_root,
            "已移除旧版“开机自启动”登录项（该功能随托盘下线）",
        ),
        Err(error) => desktop::log(data_root, &format!("移除遗留开机自启动项失败：{error}")),
    }
}
