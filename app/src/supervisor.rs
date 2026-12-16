//! `actforce` 子进程的启动、健康确认、崩溃重启与退出清理。
//!
//! GTK 只允许主线程创建/操作窗口，因此所有涉及窗口的公开入口都把动作投递到主线程
//! （`dispatch`）；内部以 `*_now` 结尾的方法只在主线程调用。

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use crate::config::{self, AppConfig, Health};
use crate::i18n::Lang;
use crate::window;

const MAIN: &str = "main";
const MAX_RESTARTS: u32 = 5;
/// 从 spawn 到健康确认的总期限。首次启动要跑 SQLite 迁移和技能索引，给足时间。
pub const STARTUP_DEADLINE: Duration = Duration::from_secs(60);
const LOG_ROTATE_BYTES: u64 = 5 * 1024 * 1024;

/// 当前子进程 pid，供信号处理器同步清理。
static CHILD_PID: AtomicI32 = AtomicI32::new(0);

#[cfg(unix)]
pub fn install_signal_handlers() {
    extern "C" fn handle(_signal: libc::c_int) {
        let pid = CHILD_PID.load(Ordering::SeqCst);
        if pid > 0 {
            // actforce 收到 SIGTERM 会优雅关闭（停 inference 子进程）；自己再
            // 确认一次，避免子进程卡在清理阶段把桌面壳一起拖住。kill / _exit
            // 均为 async-signal-safe。
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }
        }
        unsafe { libc::_exit(0) }
    }

    unsafe {
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(signal, handle as *const () as libc::sighandler_t);
        }
    }
}

#[cfg(not(unix))]
pub fn install_signal_handlers() {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Starting,
    Running,
    #[allow(dead_code)]
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    MissingBinary,
    NotExecutable,
    SpawnFailed,
    PortConflict,
    PortForbidden,
    ForeignServer,
    UiMissing,
    Crash,
    Timeout,
    LoadTimeout,
}

/// 传给 splash 的状态快照。
#[derive(Clone)]
pub struct StatusView {
    pub status: String,
    pub hint: Option<String>,
    pub detail: Option<String>,
    pub failed: bool,
    pub log_path: Option<String>,
}

struct Inner {
    state: State,
    status: String,
    detail: Option<String>,
    failure: Option<FailureKind>,
    child: Option<Child>,
    /// 子进程是否由本壳启动；接管已在运行的实例时为 false（不负责杀它）。
    owned: bool,
    #[cfg(windows)]
    job: Option<JobHandle>,
    generation: u64,
    restarts: u32,
    started_at: Instant,
    addr: Option<String>,
    /// 桌面自动登录地址（来自子进程 stdout 的 `actforce: desktop-login url=...`）。
    desktop_login_url: Option<String>,
}

pub struct Supervisor {
    config: AppConfig,
    bin: Result<PathBuf, String>,
    lang: Lang,
    quitting: AtomicBool,
    main_ready: AtomicBool,
    inner: Mutex<Inner>,
}

impl Supervisor {
    pub fn new(config: AppConfig, bin: Result<PathBuf, String>, lang: Lang) -> Arc<Self> {
        Arc::new(Self {
            config,
            bin,
            lang,
            quitting: AtomicBool::new(false),
            main_ready: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                state: State::Starting,
                status: lang.starting().to_string(),
                detail: None,
                failure: None,
                child: None,
                owned: false,
                #[cfg(windows)]
                job: None,
                generation: 0,
                restarts: 0,
                started_at: Instant::now(),
                addr: None,
                desktop_login_url: None,
            }),
        })
    }

    pub fn log_path(&self) -> PathBuf {
        self.config.log_path()
    }

    /// 壳的语言：系统 locale 决定，关窗确认框改用页面上报的语言。
    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// 桌面端点端口（心跳、退出前会话列表）；`None` 表示够不到那个后端。
    pub fn api_port(&self) -> Option<u16> {
        self.config.api_port()
    }

    /// 子进程已确认健康、控制台应当在线。
    pub fn running(&self) -> bool {
        matches!(self.lock().state, State::Running)
    }

    /// 已开始退出清理：不再重启子进程。
    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    /// 启动后剩余的总期限。健康确认通常只花几百毫秒，剩余时间都留给页面加载。
    pub fn startup_remaining(&self) -> Duration {
        let elapsed = self.lock().started_at.elapsed();
        STARTUP_DEADLINE.saturating_sub(elapsed)
    }

    pub fn start(self: &Arc<Self>, app: &AppHandle) {
        self.start_checked(app, None);
    }

    fn start_checked(self: &Arc<Self>, app: &AppHandle, expected: Option<u64>) {
        self.dispatch(app, move |supervisor, app| {
            supervisor.start_now(app, expected);
        });
    }

    pub fn restart(self: &Arc<Self>, app: &AppHandle) {
        self.dispatch(app, |supervisor, app| {
            supervisor.kill_child();
            supervisor.lock().restarts = 0;
            supervisor.start_now(app, None);
        });
    }

    pub fn open_console(self: &Arc<Self>, app: &AppHandle) {
        self.dispatch(app, |supervisor, app| supervisor.open_console_now(app));
    }

    pub fn shutdown(&self) {
        self.quitting.store(true, Ordering::SeqCst);
        self.kill_child();
    }

    /// 子进程意外退出/超时后由监控线程调用。
    pub fn fail(self: &Arc<Self>, app: &AppHandle, kind: FailureKind, detail: String) {
        self.dispatch(app, move |supervisor, app| {
            supervisor.fail_now(app, kind, detail);
        });
    }

    pub fn mark_main_ready(&self) {
        self.main_ready.store(true, Ordering::SeqCst);
    }

    pub fn main_ready(&self) -> bool {
        self.main_ready.load(Ordering::SeqCst)
    }

    pub fn status_view(&self) -> StatusView {
        let inner = self.lock();
        let hint = inner
            .failure
            .map(|kind| self.lang.failure_hint(kind).to_string());
        StatusView {
            status: inner.status.clone(),
            hint,
            detail: inner.detail.clone(),
            failed: inner.state == State::Failed,
            log_path: inner
                .failure
                .map(|_| self.config.log_path().display().to_string()),
        }
    }

    pub fn apply_status_to(&self, window: &tauri::WebviewWindow) {
        window::inject_status(window, &self.status_view(), self.lang);
    }

    /// 首次启动时服务端写在数据目录里的 admin 初始密码。
    pub fn read_credentials(&self) -> Result<String, String> {
        let lang = self.lang;
        let path = self.config.server_data_root.join("admin_password.txt");
        let password = std::fs::read_to_string(&path)
            .map_err(|_| lang.credentials_missing(&path.display().to_string()))?
            .trim()
            .to_string();
        if password.is_empty() {
            return Err(lang.credentials_empty(&path.display().to_string()));
        }
        Ok(lang.credentials_body(
            &password,
            &self.config.server_data_root.display().to_string(),
        ))
    }

    // ---------------------------------------------------------------- 主线程实现

    fn dispatch<F>(self: &Arc<Self>, app: &AppHandle, action: F)
    where
        F: FnOnce(&Arc<Self>, &AppHandle) + Send + 'static,
    {
        let supervisor = Arc::clone(self);
        let handle = app.clone();
        if let Err(error) = app.run_on_main_thread(move || action(&supervisor, &handle)) {
            eprintln!("投递主线程任务失败：{error}");
        }
    }

    fn start_now(self: &Arc<Self>, app: &AppHandle, expected: Option<u64>) {
        if self.quitting.load(Ordering::SeqCst) {
            return;
        }
        if let Some(expected) = expected {
            let inner = self.lock();
            if inner.generation != expected || inner.child.is_some() {
                return;
            }
        }
        self.main_ready.store(false, Ordering::SeqCst);
        self.quitting.store(false, Ordering::SeqCst);

        if let Some(url) = self.config.dev_url.clone() {
            self.set_running(self.lang.running_dev(), Some(url));
            self.update_ui(app);
            self.open_console_now(app);
            return;
        }

        // 先立 splash 再拆旧控制台：窗口数不归零，不会被当成用户关窗退出。
        window::ensure_splash(app, self);
        crate::window::close_console_windows(app);

        let addr = format!("127.0.0.1:{}", self.config.port);

        // 端口上已经有一个 ActForce 时直接接管，避免同一份数据被两个进程打开。
        // 只有本壳启动的子进程才会在退出时被清理。
        match config::check_health(&addr, self.lang) {
            Health::Ready => {
                self.set_running(&self.lang.running_at(&addr), Some(addr));
                {
                    let mut inner = self.lock();
                    inner.owned = false;
                    inner.child = None;
                    inner.desktop_login_url = None;
                    inner.generation += 1;
                    inner.restarts = 0;
                    inner.started_at = Instant::now();
                }
                self.update_ui(app);
                self.open_console_now(app);
                return;
            }
            Health::Foreign { detail } => {
                self.fail_now(app, FailureKind::ForeignServer, detail);
                return;
            }
            Health::Unreachable => {}
        }

        let spawned = self.spawn_child();
        let mut child = match spawned {
            Ok(value) => value,
            Err((kind, message)) => {
                self.fail_now(app, kind, message);
                return;
            }
        };
        let stdout = child.stdout.take();

        let generation = {
            let mut inner = self.lock();
            inner.generation += 1;
            inner.state = State::Starting;
            inner.status = self.lang.starting().to_string();
            inner.detail = None;
            inner.failure = None;
            inner.child = Some(child);
            inner.owned = true;
            inner.addr = Some(addr.clone());
            inner.desktop_login_url = None;
            inner.started_at = Instant::now();
            inner.generation
        };

        if let Some(stdout) = stdout {
            self.read_child_stdout(app.clone(), stdout, generation);
        }
        self.update_ui(app);
        self.monitor(app.clone(), generation, addr);
    }

    fn open_console_now(self: &Arc<Self>, app: &AppHandle) {
        if let Some(window) = app.get_webview_window(MAIN) {
            window::bring_to_front(&window);
            return;
        }

        let target = if let Some(url) = self.config.dev_url.clone() {
            url
        } else {
            let (state, addr, desktop_login_url) = {
                let inner = self.lock();
                (
                    inner.state,
                    inner.addr.clone(),
                    inner.desktop_login_url.clone(),
                )
            };
            match (state, addr) {
                (State::Running, Some(addr)) => desktop_login_url
                    .unwrap_or_else(|| format!("http://{addr}/")),
                _ => {
                    window::ensure_splash(app, self);
                    self.update_ui(app);
                    return;
                }
            }
        };

        window::open_main(app, self, &target);
    }

    /// 读取子进程 stdout：把普通日志行写入日志文件，同时捕获桌面登录地址
    /// （该行含令牌，绝不能写日志）。
    fn read_child_stdout(self: &Arc<Self>, app: AppHandle, stdout: ChildStdout, generation: u64) {
        let supervisor = Arc::clone(self);
        let log_path = self.config.log_path();
        std::thread::spawn(move || {
            let mut log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .ok();
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if let Some(rest) = line.strip_prefix("actforce: desktop-login ") {
                    if let Some(url) = rest.trim().strip_prefix("url=") {
                        let url = url.trim().to_string();
                        let applied = {
                            let mut inner = supervisor.lock();
                            if inner.generation == generation {
                                inner.desktop_login_url = Some(url.clone());
                                true
                            } else {
                                false
                            }
                        };
                        if applied {
                            let target = url.clone();
                            let sup = Arc::clone(&supervisor);
                            let handle = app.clone();
                            sup.dispatch(&handle, move |supervisor, app| {
                                if let Some(window) = app.get_webview_window(MAIN) {
                                    if let Ok(parsed) = target.parse::<tauri::Url>() {
                                        let _ = window.navigate(parsed);
                                    }
                                } else if supervisor.running() {
                                    supervisor.open_console_now(app);
                                }
                            });
                        }
                    }
                    continue;
                }
                if let Some(log) = log.as_mut() {
                    let _ = writeln!(log, "{line}");
                }
            }
            if let Some(log) = log.as_mut() {
                let _ = log.flush();
            }
        });
    }

    fn spawn_child(&self) -> Result<Child, (FailureKind, String)> {
        let bin = self
            .bin
            .as_ref()
            .map_err(|error| (FailureKind::MissingBinary, error.clone()))?;
        let log_path = self.config.log_path();
        rotate_log(&log_path);
        let lang = self.lang;
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|error| {
                (
                    FailureKind::SpawnFailed,
                    lang.open_log_failed(&log_path.display().to_string(), &error.to_string()),
                )
            })?;
        let log_err = log.try_clone().map_err(|error| {
            (
                FailureKind::SpawnFailed,
                lang.dup_log_failed(&error.to_string()),
            )
        })?;

        let mut command = Command::new(bin);
        command
            .env("ACTFORCE_HOST", "127.0.0.1")
            .env("ACTFORCE_PORT", self.config.port.to_string())
            .env("ACTFORCE_DATA_ROOT", &self.config.server_data_root)
            .env("ACTFORCE_DESKTOP_MODE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log_err));

        if let Some(web_dir) = &self.config.web_dir {
            command.env("ACTFORCE_PUBLIC_DIR", web_dir);
        }
        if let Some(path) = self.config.child_path() {
            command.env("PATH", path);
        }
        if std::env::var_os("RUST_LOG").is_none() {
            command.env("RUST_LOG", "info,sqlx=warn");
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                command.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let child = command.spawn().map_err(|error| {
            (
                classify_spawn_error(error.kind()),
                self.lang
                    .spawn_failed(&bin.display().to_string(), &error.to_string()),
            )
        })?;
        CHILD_PID.store(child.id() as i32, Ordering::SeqCst);

        #[cfg(windows)]
        unsafe {
            if let Some(job) = assign_to_job(&child) {
                self.lock().job = Some(job);
            }
        }

        Ok(child)
    }

    fn monitor(self: &Arc<Self>, app: AppHandle, generation: u64, addr: String) {
        let supervisor = Arc::clone(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(300));
            let (state, exited, elapsed) = {
                let mut inner = supervisor.lock();
                if inner.generation != generation {
                    return;
                }
                let exited = match inner.child.as_mut() {
                    Some(child) => !matches!(child.try_wait(), Ok(None)),
                    None => true,
                };
                (inner.state, exited, inner.started_at.elapsed())
            };

            if exited {
                supervisor.on_child_exit(&app, generation);
                return;
            }

            match config::check_health(&addr, supervisor.lang) {
                Health::Ready => {
                    if state != State::Running {
                        supervisor.on_running(&app, generation, addr.clone());
                    }
                }
                Health::Foreign { detail } => {
                    supervisor.fail(&app, FailureKind::ForeignServer, detail);
                    return;
                }
                Health::Unreachable => {
                    // 只在“还没就绪”阶段算超时：服务跑起来以后，偶发的一次
                    // 健康检查失败（例如正在跑长迁移）不该把进程杀掉。
                    if state != State::Running && elapsed > STARTUP_DEADLINE {
                        let detail = timeout_detail(&supervisor, supervisor.lang.waiting_health());
                        supervisor.fail(&app, FailureKind::Timeout, detail);
                        return;
                    }
                }
            }
        });
    }

    fn on_running(self: &Arc<Self>, app: &AppHandle, generation: u64, addr: String) {
        if self.config.web_dir.is_none() {
            let lang = self.lang;
            self.fail(
                app,
                FailureKind::UiMissing,
                lang.ui_empty(&addr, &self.config.log_path().display().to_string()),
            );
            return;
        }
        self.dispatch(app, move |supervisor, app| {
            let has_desktop_login = {
                let mut inner = supervisor.lock();
                if inner.generation != generation || !inner.owned {
                    return;
                }
                inner.state = State::Running;
                inner.status = supervisor.lang.running_at(&addr);
                inner.detail = None;
                inner.failure = None;
                inner.addr = Some(addr);
                inner.desktop_login_url.is_some()
            };
            let _ = has_desktop_login;
            supervisor.update_ui(app);
            supervisor.open_console_now(app);
        });
    }

    fn on_child_exit(self: &Arc<Self>, app: &AppHandle, generation: u64) {
        if self.quitting.load(Ordering::SeqCst) {
            return;
        }

        let (retry, failure) = {
            let mut inner = self.lock();
            if inner.generation != generation {
                return;
            }
            let status = inner
                .child
                .as_mut()
                .and_then(|child| child.try_wait().ok().flatten());
            inner.child = None;
            inner.addr = None;
            inner.desktop_login_url = None;
            inner.owned = false;
            CHILD_PID.store(0, Ordering::SeqCst);
            let exit_detail = match status {
                Some(status) => self.lang.exited_with(&status.to_string()),
                None => self.lang.exited().to_string(),
            };

            if inner.failure.is_some() {
                return;
            }

            // 端口冲突/无权限重试也不会成功，直接报错；其余意外退出才退避重启。
            let kind = classify_exit(&self.config.log_path());
            if kind == FailureKind::Crash
                && self.config.restart_on_failure
                && inner.restarts < MAX_RESTARTS
            {
                inner.restarts += 1;
                let delay = 1u64 << (inner.restarts - 1).min(5);
                inner.state = State::Starting;
                inner.status = self.lang.restarting_in(delay);
                inner.detail = Some(exit_detail);
                (Some((Duration::from_secs(delay), inner.generation)), None)
            } else {
                let detail = with_log_tail(
                    &self.config.log_path(),
                    self.lang,
                    format!(
                        "{exit_detail}\n\n{}{}",
                        self.lang.log_label(),
                        self.config.log_path().display()
                    ),
                );
                (None, Some((kind, detail)))
            }
        };

        if let Some((delay, generation)) = retry {
            self.dispatch(app, |supervisor, app| {
                // 先立 splash 再拆控制台，避免窗口数归零被当成用户退出。
                window::ensure_splash(app, supervisor);
                if let Some(window) = app.get_webview_window(MAIN) {
                    let _ = window.destroy();
                }
                supervisor.update_ui(app);
            });
            let supervisor = Arc::clone(self);
            let handle = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                supervisor.start_checked(&handle, Some(generation));
            });
            return;
        }

        if let Some((kind, detail)) = failure {
            self.dispatch(app, move |supervisor, app| {
                supervisor.fail_now(app, kind, detail);
            });
        }
    }

    fn fail_now(self: &Arc<Self>, app: &AppHandle, kind: FailureKind, detail: String) {
        let generation = {
            let mut inner = self.lock();
            inner.state = State::Failed;
            inner.status = self.lang.failure_title(kind).to_string();
            inner.failure = Some(kind);
            inner.detail = Some(with_log_tail(&self.config.log_path(), self.lang, detail));
            inner.addr = None;
            inner.desktop_login_url = None;
            inner.generation
        };
        // 先把 splash 立起来再拆控制台：中间不留“零窗口”时刻，否则 Tauri 会
        // 把它当成用户退出（`ExitRequested`），失败页一闪而过。
        window::ensure_splash(app, self);
        crate::window::close_console_windows(app);
        // 超时/健康失败时子进程可能还活着；在后台清理，避免阻塞主线程。
        // 只清理本次 generation，避免用户点重试后误杀新启动的子进程。
        let supervisor = Arc::clone(self);
        std::thread::spawn(move || supervisor.kill_child_generation(Some(generation)));
        self.update_ui(app);
    }

    fn set_running(self: &Arc<Self>, status: &str, addr: Option<String>) {
        let mut inner = self.lock();
        inner.state = State::Running;
        inner.status = status.to_string();
        inner.detail = None;
        inner.failure = None;
        inner.addr = addr;
    }

    fn update_ui(self: &Arc<Self>, app: &AppHandle) {
        window::inject_status_to_splash(app, self);
    }

    fn kill_child(&self) {
        self.kill_child_generation(None);
    }

    fn kill_child_generation(&self, expected: Option<u64>) {
        let mut child = {
            let mut inner = self.lock();
            if let Some(expected) = expected {
                if inner.generation != expected {
                    return;
                }
            }
            inner.generation += 1;
            inner.addr = None;
            inner.desktop_login_url = None;
            CHILD_PID.store(0, Ordering::SeqCst);
            #[cfg(windows)]
            if let Some(job) = inner.job.take() {
                unsafe { job.terminate() };
            }
            if !inner.owned {
                inner.owned = false;
                return;
            }
            inner.owned = false;
            inner.child.take()
        };
        let Some(child) = child.as_mut() else {
            return;
        };
        let pid = child.id() as i32;

        // actforce 收到 SIGTERM/SIGINT 会优雅关闭（停 inference 子进程等）。
        #[cfg(unix)]
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
        #[cfg(windows)]
        {
            let _ = child.kill();
        }

        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => {
                    #[cfg(unix)]
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

fn classify_spawn_error(kind: std::io::ErrorKind) -> FailureKind {
    use std::io::ErrorKind;
    match kind {
        ErrorKind::NotFound => FailureKind::MissingBinary,
        ErrorKind::PermissionDenied => FailureKind::NotExecutable,
        _ => FailureKind::SpawnFailed,
    }
}

/// 从日志末尾判断子进程为什么退出：端口冲突/无权限需要单独提示。
fn classify_exit(log_path: &Path) -> FailureKind {
    let tail = log_tail(log_path, 40).to_ascii_lowercase();
    if tail.contains("address already in use") || tail.contains("os error 98") {
        return FailureKind::PortConflict;
    }
    if tail.contains("permission denied") || tail.contains("os error 13") {
        return FailureKind::PortForbidden;
    }
    FailureKind::Crash
}

fn timeout_detail(supervisor: &Supervisor, prefix: &str) -> String {
    let lang = supervisor.lang;
    with_log_tail(
        &supervisor.config.log_path(),
        lang,
        lang.timeout_detail(
            prefix,
            STARTUP_DEADLINE.as_secs(),
            &supervisor.config.log_path().display().to_string(),
        ),
    )
}

fn rotate_log(path: &Path) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() <= LOG_ROTATE_BYTES {
        return;
    }
    let rotated = path.with_file_name(format!(
        "{}.1",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("actforce.log")
    ));
    let _ = std::fs::rename(path, rotated);
}

fn with_log_tail(path: &Path, lang: Lang, text: String) -> String {
    let tail = log_tail(path, 20);
    if tail.is_empty() {
        text
    } else {
        format!("{text}\n\n{}\n{tail}", lang.log_end())
    }
}

fn log_tail(path: &Path, lines: usize) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    let joined = strip_ansi(&all[start..].join("\n"));
    let count = joined.chars().count();
    if count > 2000 {
        joined.chars().skip(count - 2000).collect()
    } else {
        joined
    }
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for code in chars.by_ref() {
                if code.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_error_classification() {
        use std::io::ErrorKind;
        assert_eq!(
            classify_spawn_error(ErrorKind::NotFound),
            FailureKind::MissingBinary
        );
        assert_eq!(
            classify_spawn_error(ErrorKind::PermissionDenied),
            FailureKind::NotExecutable
        );
        assert_eq!(
            classify_spawn_error(ErrorKind::Other),
            FailureKind::SpawnFailed
        );
    }

    #[test]
    fn ansi_is_stripped() {
        assert_eq!(strip_ansi("\u{1b}[2mabc\u{1b}[0m"), "abc");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn exit_reason_is_read_from_the_log_tail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("actforce.log");

        std::fs::write(
            &log,
            "ERROR binding 127.0.0.1:6173: Address already in use\n",
        )
        .unwrap();
        assert_eq!(classify_exit(&log), FailureKind::PortConflict);

        std::fs::write(&log, "ERROR binding: Permission denied (os error 13)\n").unwrap();
        assert_eq!(classify_exit(&log), FailureKind::PortForbidden);

        std::fs::write(&log, "thread 'main' panicked at src/main.rs\n").unwrap();
        assert_eq!(classify_exit(&log), FailureKind::Crash);

        assert_eq!(
            classify_exit(&dir.path().join("missing.log")),
            FailureKind::Crash
        );
    }
}

#[cfg(windows)]
#[derive(Debug, Clone, Copy)]
struct JobHandle(isize);

#[cfg(windows)]
impl JobHandle {
    unsafe fn terminate(self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        TerminateJobObject(self.0 as _, 1);
        CloseHandle(self.0 as _);
    }
}

#[cfg(windows)]
unsafe fn assign_to_job(child: &Child) -> Option<JobHandle> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
    if job.is_null() {
        return None;
    }

    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let ok = SetInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        &limits as *const _ as *const _,
        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
    );
    if ok == 0 {
        CloseHandle(job);
        return None;
    }
    if AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 {
        CloseHandle(job);
        return None;
    }
    Some(JobHandle(job as isize))
}
