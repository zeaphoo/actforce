//! 桌面壳配置：应用数据目录、稳定端口、actforce 定位、前端资源目录与健康确认。
//!
//! 端口是稳定 origin 的一部分：webview 的 localStorage、cookie 和缓存都以
//! `http://127.0.0.1:<port>` 为键，因此这里不在冲突时随机换端口。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tauri::{AppHandle, Manager};

use crate::i18n::Lang;
use crate::prefs::Prefs;

/// 桌面壳默认端口，与 `desktop/configs/actforce.json` 中的 `defaultUrl` 保持一致。
pub const DEFAULT_PORT: u16 = 6173;
/// 服务端 `/health` 里的归属标识。
pub const SERVER_NAME: &str = "actforce";
/// 单次健康请求的超时。
const HEALTH_TIMEOUT: Duration = Duration::from_millis(600);

#[derive(Debug, Clone)]
pub struct AppConfig {
    /// 桌面壳自己的数据目录（`desktop.toml`、日志），即 Tauri 的 app data 目录。
    pub data_root: PathBuf,
    /// 传给 actforce 的 `ACTFORCE_DATA_ROOT`（数据库、技能、附件都在这里）。
    pub server_data_root: PathBuf,
    /// 传给 actforce 的监听端口。
    pub port: u16,
    /// 仅 debug：直接加载外部 URL（Vite），跳过 spawn 与监督。
    pub dev_url: Option<String>,
    /// 子进程意外退出时是否自动重启。
    pub restart_on_failure: bool,
    /// 传给 actforce 的 `ACTFORCE_PUBLIC_DIR`；None 表示找不到前端产物。
    pub web_dir: Option<PathBuf>,
    /// 随包分发的辅助二进制目录（`agent-doc`、`qsv` 等），会前置到 PATH。
    pub bin_dir: Option<PathBuf>,
}

impl AppConfig {
    pub fn resolve(app: &AppHandle, prefs: &Prefs, lang: Lang) -> Result<Self, String> {
        let data_root = app
            .path()
            .app_data_dir()
            .map_err(|error| lang.data_dir_failed(&error.to_string()))?;
        std::fs::create_dir_all(&data_root).map_err(|error| {
            lang.create_data_dir_failed(&data_root.display().to_string(), &error.to_string())
        })?;

        let server_data_root = data_root.join("data");
        std::fs::create_dir_all(&server_data_root).map_err(|error| {
            lang.create_server_data_dir_failed(
                &server_data_root.display().to_string(),
                &error.to_string(),
            )
        })?;

        let resource_dir = app.path().resource_dir().ok();
        let dev = cfg!(debug_assertions);

        Ok(Self {
            web_dir: resolve_web_dir(resource_dir.as_deref(), dev),
            bin_dir: resolve_bin_dir(resource_dir.as_deref(), dev),
            data_root,
            server_data_root,
            port: prefs.port(),
            dev_url: dev_url(),
            restart_on_failure: true,
        })
    }

    /// 桌面壳查询服务端端点（心跳、退出前会话列表）用的端口。
    ///
    /// 正常情况就是壳自己 spawn 的端口；debug 的 dev URL 指向本机前端开发服务器
    /// 时（Vite 把 `/api` 代理给后端），用它自己的端口。返回 `None` 表示壳够不到
    /// 那个后端（远程地址或 https），看门狗与退出前查询都跳过。
    pub fn api_port(&self) -> Option<u16> {
        match &self.dev_url {
            Some(url) => loopback_api_port(url),
            None => Some(self.port),
        }
    }

    /// 服务端日志（`actforce` 的 stdout/stderr）。
    pub fn log_path(&self) -> PathBuf {
        self.data_root.join("actforce.log")
    }

    /// 子进程 PATH：随包二进制目录在前，方便 `agent-doc`/`qsv` 之类按名字调用。
    pub fn child_path(&self) -> Option<std::ffi::OsString> {
        let bin_dir = self.bin_dir.as_ref()?;
        let mut dirs = vec![bin_dir.clone()];
        if let Some(existing) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&existing));
        }
        std::env::join_paths(dirs).ok()
    }
}

/// dev URL 是本机 http 地址时，桌面端点就走它的端口；远程地址或 https 不判定
/// （桌面壳的极简 HTTP 客户端没有 TLS）。
fn loopback_api_port(dev_url: &str) -> Option<u16> {
    let url = tauri::Url::parse(dev_url).ok()?;
    if url.scheme() != "http" {
        return None;
    }
    let host = url.host_str()?;
    let loopback =
        host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "::1" | "[::1]");
    if !loopback {
        return None;
    }
    Some(url.port_or_known_default().unwrap_or(80))
}

/// 仅 debug 构建支持 UI 热更新入口。
fn dev_url() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("ACTFORCE_DESKTOP_URL")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 前端产物目录：`ACTFORCE_DESKTOP_WEB_DIR` > debug 的仓库 `web/dist` > 资源目录 `web/`。
pub fn resolve_web_dir(resource_dir: Option<&Path>, dev: bool) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("ACTFORCE_DESKTOP_WEB_DIR") {
        candidates.push(PathBuf::from(dir));
    }
    if dev {
        candidates.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("web")
                .join("dist"),
        );
    }
    if let Some(dir) = resource_dir {
        candidates.push(dir.join("web"));
    }
    candidates
        .into_iter()
        .find(|dir| dir.join("index.html").is_file())
        .map(|dir| std::fs::canonicalize(&dir).unwrap_or(dir))
}

/// 随包分发的二进制目录（`<resources>/bin`）。
pub fn resolve_bin_dir(resource_dir: Option<&Path>, dev: bool) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = resource_dir {
        candidates.push(dir.join("bin"));
    }
    if dev {
        candidates.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("target")
                .join("release"),
        );
    }
    candidates.into_iter().find(|dir| dir.is_dir())
}

/// 定位 `actforce` 可执行文件。
///
/// 发布构建只查应用同目录、`<resources>/bin` 和资源目录，绝不查 `PATH`；调试
/// 构建额外查仓库 `target/{debug,release}` 与 `PATH`，方便 `cargo tauri dev`。
pub fn locate_actforce(
    resource_dir: Option<&Path>,
    dev: bool,
    lang: Lang,
) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().ok();
    let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();
    locate_in(&exe, resource_dir, dev, &path_dirs, lang)
}

fn locate_in(
    exe: &Option<PathBuf>,
    resource_dir: Option<&Path>,
    dev: bool,
    path_dirs: &[PathBuf],
    lang: Lang,
) -> Result<PathBuf, String> {
    let names = executable_names();
    let mut tried: Vec<String> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();

    if let Some(dir) = exe.as_ref().and_then(|exe| exe.parent()) {
        if let Some(found) = find_in(dir, &names, &mut tried, &mut seen) {
            return Ok(found);
        }
    }

    if let Some(dir) = resource_dir {
        for candidate in [dir.join("bin"), dir.to_path_buf()] {
            if let Some(found) = find_in(&candidate, &names, &mut tried, &mut seen) {
                return Ok(found);
            }
        }
    }

    if dev {
        if let Some(dir) = exe.as_ref().and_then(|exe| exe.parent()) {
            // app/target/<profile>/ActForceApp → 仓库根 target/<profile>/actforce
            for profile in ["debug", "release"] {
                let candidate = dir
                    .join("..")
                    .join("..")
                    .join("..")
                    .join("target")
                    .join(profile);
                if let Some(found) = find_in(&candidate, &names, &mut tried, &mut seen) {
                    return Ok(found);
                }
            }
        }
        for dir in path_dirs {
            if let Some(found) = find_in(dir, &names, &mut tried, &mut seen) {
                return Ok(found);
            }
        }
        tried.push(lang.path_entry().to_string());
    }

    Err(lang.binary_not_found(&tried.join("\n  - ")))
}

fn find_in(
    dir: &Path,
    names: &[&'static str],
    tried: &mut Vec<String>,
    seen: &mut Vec<PathBuf>,
) -> Option<PathBuf> {
    for name in names {
        let candidate = dir.join(name);
        if seen.iter().any(|item| item == &candidate) {
            continue;
        }
        if candidate.is_file() {
            return Some(std::fs::canonicalize(&candidate).unwrap_or(candidate));
        }
        seen.push(candidate.clone());
        tried.push(candidate.display().to_string());
    }
    None
}

fn executable_names() -> [&'static str; 2] {
    if cfg!(windows) {
        ["actforce.exe", "actforce"]
    } else {
        ["actforce", "actforce.exe"]
    }
}

/// 健康检查结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    /// 确认是 actforce 服务。
    Ready,
    /// 连接失败或超时：子进程可能仍在启动。
    Unreachable,
    /// 有 HTTP 响应，但不是 actforce（端口被其他程序占用）。
    Foreign { detail: String },
}

/// 对回环地址做一次原始 HTTP 健康检查。
pub fn check_health(addr: &str, lang: Lang) -> Health {
    let Ok(addr) = addr.parse::<SocketAddr>() else {
        return Health::Foreign {
            detail: lang.invalid_listen_addr(addr),
        };
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, HEALTH_TIMEOUT) else {
        return Health::Unreachable;
    };
    let _ = stream.set_read_timeout(Some(HEALTH_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HEALTH_TIMEOUT));

    let request = format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return Health::Unreachable;
    }

    let mut response = Vec::new();
    // A slow/busy server is not a foreign server. Only a complete HTTP response
    // containing another app's body is foreign; I/O errors/timeouts stay
    // retryable until the startup deadline.
    if stream.read_to_end(&mut response).is_err() {
        return Health::Unreachable;
    }
    let text = String::from_utf8_lossy(&response);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return Health::Unreachable;
    };
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        return Health::Foreign {
            detail: lang.health_not_200(head.lines().next().unwrap_or("unknown")),
        };
    }
    if !is_actforce_body(body) {
        return Health::Foreign {
            detail: lang.health_foreign().to_string(),
        };
    }
    Health::Ready
}

/// `/health` 的 JSON 里应该带 `"name":"actforce"`。
fn is_actforce_body(body: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    value.get("name").and_then(|name| name.as_str()) == Some(SERVER_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_tree(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "actforce-locate-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp");
        dir
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("parent");
        std::fs::write(path, b"").expect("write");
    }

    #[test]
    fn exe_dir_wins() {
        let root = temp_tree("exe");
        let exe_dir = root.join("bin");
        let exe = exe_dir.join("ActForceApp");
        touch(&exe);
        touch(&exe_dir.join("actforce"));
        let found = locate_in(&Some(exe), None, false, &[], Lang::En).expect("found");
        assert_eq!(
            found,
            std::fs::canonicalize(exe_dir.join("actforce")).unwrap()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn resource_bin_is_checked_in_release() {
        let root = temp_tree("resource");
        let exe = root.join("usr/bin/ActForceApp");
        touch(&exe);
        let resource = root.join("usr/lib/ActForce");
        touch(&resource.join("bin/actforce"));
        let found = locate_in(&Some(exe), Some(&resource), false, &[], Lang::En).expect("found");
        assert_eq!(
            found,
            std::fs::canonicalize(resource.join("bin/actforce")).unwrap()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn release_ignores_path() {
        let root = temp_tree("path");
        let exe = root.join("bin/ActForceApp");
        touch(&exe);
        let path_dir = root.join("path");
        touch(&path_dir.join("actforce"));
        let error =
            locate_in(&Some(exe), None, false, &[path_dir], Lang::En).expect_err("must fail");
        assert!(error.contains("actforce executable not found"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn debug_falls_back_to_repo_target() {
        let root = temp_tree("dev");
        let exe = root.join("app/target/debug/ActForceApp");
        touch(&exe);
        let repo_bin = root.join("target/debug/actforce");
        touch(&repo_bin);
        let found = locate_in(&Some(exe), None, true, &[], Lang::En).expect("found");
        assert_eq!(found, std::fs::canonicalize(repo_bin).unwrap());
        let _ = std::fs::remove_dir_all(root);
    }

    fn serve_once(response: &'static str) -> (String, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 2048];
            let read = stream.read(&mut request).unwrap_or(0);
            let _ = stream.write_all(response.as_bytes());
            String::from_utf8_lossy(&request[..read]).to_string()
        });
        (addr.to_string(), handle)
    }

    #[test]
    fn dev_urls_only_map_to_a_local_http_port() {
        assert_eq!(loopback_api_port("http://localhost:5193"), Some(5193));
        assert_eq!(loopback_api_port("http://127.0.0.1:5193"), Some(5193));
        assert_eq!(loopback_api_port("http://[::1]:5193"), Some(5193));
        assert_eq!(loopback_api_port("http://localhost"), Some(80));
        assert_eq!(loopback_api_port("https://localhost:5193"), None);
        assert_eq!(loopback_api_port("http://192.168.1.5:5193"), None);
        assert_eq!(loopback_api_port("http://example.com"), None);
        assert_eq!(loopback_api_port("not a url"), None);
    }

    #[test]
    fn health_check_recognizes_actforce() {
        let (addr, handle) = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"status\":\"ok\",\"name\":\"actforce\",\"version\":\"0.1.0\"}",
        );
        assert_eq!(check_health(&addr, Lang::En), Health::Ready);
        let request = handle.join().expect("join");
        assert!(request.contains("GET /health HTTP/1.1"), "{request}");
    }

    #[test]
    fn health_check_rejects_foreign_server() {
        let (addr, handle) = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<html>other app</html>",
        );
        assert!(matches!(
            check_health(&addr, Lang::En),
            Health::Foreign { .. }
        ));
        let _ = handle.join();
    }

    #[test]
    fn health_check_treats_incomplete_response_as_retryable() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            // Close without a response (connection reset / empty body).
        });
        assert_eq!(
            check_health(&addr.to_string(), Lang::En),
            Health::Unreachable
        );
        let _ = handle.join();
    }

    #[test]
    fn health_body_requires_name() {
        assert!(is_actforce_body(r#"{"status":"ok","name":"actforce"}"#));
        assert!(!is_actforce_body(r#"{"status":"ok"}"#));
        assert!(!is_actforce_body(r#"{"name":"pi-star"}"#));
        assert!(!is_actforce_body("not json"));
    }
}
