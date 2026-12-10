//! 桌面壳日志：`<data_root>/desktop.log`。
//!
//! 托盘与可调偏好已下线（关窗即退出），这里只剩外壳自己的诊断日志。

use std::io::Write;
use std::path::Path;

pub const LOG_FILE: &str = "desktop.log";

pub fn log(data_root: &Path, message: &str) {
    let path = data_root.join(LOG_FILE);
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let _ = writeln!(file, "{message}");
}
