//! 仅内置于 splash 的桌面动作。主窗口没有 capability，调不到这里。

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Manager};

use crate::i18n::Lang;
use crate::supervisor::Supervisor;

#[tauri::command]
pub fn desktop_action(app: AppHandle, action: String) -> Result<(), String> {
    match action.as_str() {
        "retry" => {
            if let Some(supervisor) = app.try_state::<Arc<Supervisor>>() {
                supervisor.restart(&app);
            }
            Ok(())
        }
        "quit" => {
            let supervisor = app
                .try_state::<Arc<Supervisor>>()
                .map(|state| Arc::clone(&state));
            let handle = app.clone();
            // 清理可能需要几秒，放到后台，避免阻塞 IPC。
            std::thread::spawn(move || {
                if let Some(supervisor) = supervisor {
                    supervisor.shutdown();
                }
                handle.exit(0);
            });
            Ok(())
        }
        "open-log" => {
            let Some(supervisor) = app.try_state::<Arc<Supervisor>>() else {
                return Err(Lang::detect().supervisor_missing().to_string());
            };
            open_path(&supervisor.log_path(), supervisor.lang())
        }
        other => Err(Lang::detect().unknown_action(other)),
    }
}

/// splash 的「登录凭据」按钮：读取首次启动生成的 admin 初始密码。
#[tauri::command]
pub fn read_credentials(app: AppHandle) -> Result<String, String> {
    let Some(supervisor) = app.try_state::<Arc<Supervisor>>() else {
        return Err(Lang::detect().supervisor_missing().to_string());
    };
    supervisor.read_credentials()
}

fn open_path(path: &Path, lang: Lang) -> Result<(), String> {
    if !path.exists() {
        std::fs::write(path, b"").map_err(|error| lang.create_log_failed(&error.to_string()))?;
    }

    #[cfg(target_os = "macos")]
    let command = {
        let mut command = std::process::Command::new("open");
        command.arg(path);
        command
    };
    #[cfg(windows)]
    let command = {
        let mut command = std::process::Command::new("cmd");
        command.arg("/C").arg("start").arg("").arg(path);
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(path);
        command
    };

    crate::window::spawn_and_reap(command)
        .map_err(|error| lang.open_path_failed(&path.display().to_string(), &error.to_string()))
}
