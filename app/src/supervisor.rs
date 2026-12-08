//! `actforce` 子进程的启动、健康确认、崩溃重启与退出清理。
//!
//! GTK 只允许主线程创建/操作窗口，因此所有涉及窗口的公开入口都把动作投递到主线程
//! （`dispatch`）；内部以 `*_now` 结尾的方法只在主线程调用。

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::menu::MenuItem;
use tauri::{AppHandle, Manager, Wry};

use crate::config::{self, AppConfig, Health};
use crate::window;

/// 托盘图标 id。
pub const TRAY_ID: &str = "actforce";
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

impl State {
    fn label(self, addr: Option<&str>) -> String {
        match self {
            State::Starting => "启动中…".to_string(),
            State::Running => match addr {
                Some(addr) => format!("运行中 · {addr}"),
                None => "运行中".to_string(),
            },
            State::Stopped => "已停止".to_string(),
            State::Failed => "异常".to_string(),
        }
    }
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

impl FailureKind {
    pub fn copy(self) -> (&'static str, &'static str) {
        match self {
            Self::MissingBinary => (
                "安装可能不完整",
                "找不到随包分发的 actforce。常见原因：安装包不完整、解压时漏了文件、被杀毒软件隔离。请重新安装，或检查下方已尝试的路径。",
            ),
            Self::NotExecutable => (
                "actforce 无法运行",
                "内置的 actforce 缺少执行权限，通常是解压方式导致。请重新安装。",
            ),
            Self::SpawnFailed => ("服务启动失败", "系统拒绝启动 actforce，详情见下方。"),
            Self::PortConflict => (
                "端口被占用",
                "监听端口已被其他进程占用。请关闭占用该端口的程序后重试；若占用者是另一个 ActForce，请先退出它，或在 desktop.toml 中修改 port。",
            ),
            Self::PortForbidden => (
                "没有权限使用该端口",
                "1024 以下的端口需要特权。请在 desktop.toml 中改用 1024 以上的端口。",
            ),
            Self::ForeignServer => (
                "端口已被其他程序占用",
                "健康检查没有确认到 ActForce。桌面壳不会加载陌生页面；请释放该端口或修改 desktop.toml 中的 port。",
            ),
            Self::UiMissing => (
                "前端资源缺失",
                "ActForce 已启动，但随包的前端产物为空。请重新构建安装包：先在 web/ 执行 `pnpm build`，再执行 `scripts/package-desktop.sh`。",
            ),
            Self::Crash => ("ActForce 已停止", "actforce 进程异常退出，日志末尾见下方。"),
            Self::Timeout => (
                "服务没有按时就绪",
                "等待 60 秒仍未通过健康检查，日志末尾见下方。",
            ),
            Self::LoadTimeout => (
                "页面加载超时",
                "ActForce 已就绪，但主窗口在启动期限内没有加载完成。请重试，或查看日志。",
            ),
        }
    }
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
}

pub struct Supervisor {
    config: AppConfig,
    bin: Result<PathBuf, String>,
    status_item: MenuItem<Wry>,
    quitting: AtomicBool,
    main_ready: AtomicBool,
    inner: Mutex<Inner>,
}

impl Supervisor {
    pub fn new(
        config: AppConfig,
        bin: Result<PathBuf, String>,
        status_item: MenuItem<Wry>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            bin,
            status_item,
            quitting: AtomicBool::new(false),
            main_ready: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                state: State::Starting,
                status: "正在启动 ActForce…".to_string(),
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
            }),
        })
    }

    pub fn log_path(&self) -> PathBuf {
        self.config.log_path()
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
        let hint = inner.failure.map(|kind| kind.copy().1.to_string());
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
        window::inject_status(window, &self.status_view());
    }

    /// 首次启动时服务端写在数据目录里的 admin 初始密码。
    pub fn read_credentials(&self) -> Result<String, String> {
        let path = self.config.server_data_root.join("admin_password.txt");
        let password = std::fs::read_to_string(&path)
            .map_err(|_| {
                format!(
                    "没有找到初始密码文件（{}）。\n\n只有在首次创建 admin 账号时才会生成它；\
                     如果你已经改过密码，请用修改后的密码登录。",
                    path.display()
                )
            })?
            .trim()
            .to_string();
        if password.is_empty() {
            return Err(format!("初始密码文件为空：{}", path.display()));
        }
        Ok(format!(
            "登录名：admin\n初始密码：{password}\n\n数据目录：{}\n\n首次登录后请在「设置 → 账号」里修改密码。",
            self.config.server_data_root.display()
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
        crate::window::close_console_windows(app);
        self.main_ready.store(false, Ordering::SeqCst);
        self.quitting.store(false, Ordering::SeqCst);

        if let Some(url) = self.config.dev_url.clone() {
            self.set_running("运行中 · 开发服务器", Some(url));
            self.update_ui(app);
            if !self.config.hidden {
                self.open_console_now(app);
            }
            return;
        }

        if !self.config.hidden || self.lock().failure.is_some() {
            window::ensure_splash(app, self);
        }

        let addr = format!("127.0.0.1:{}", self.config.port);

        // 端口上已经有一个 ActForce 时直接接管，避免同一份数据被两个进程打开。
        // 只有本壳启动的子进程才会在退出时被清理。
        match config::check_health(&addr) {
            Health::Ready => {
                self.set_running(&format!("运行中 · {addr}"), Some(addr));
                {
                    let mut inner = self.lock();
                    inner.owned = false;
                    inner.child = None;
                    inner.generation += 1;
                    inner.restarts = 0;
                    inner.started_at = Instant::now();
                }
                self.update_ui(app);
                if !self.config.hidden {
                    self.open_console_now(app);
                }
                return;
            }
            Health::Foreign { detail } => {
                self.fail_now(app, FailureKind::ForeignServer, detail);
                return;
            }
            Health::Unreachable => {}
        }

        let spawned = self.spawn_child();
        let child = match spawned {
            Ok(value) => value,
            Err((kind, message)) => {
                self.fail_now(app, kind, message);
                return;
            }
        };

        let generation = {
            let mut inner = self.lock();
            inner.generation += 1;
            inner.state = State::Starting;
            inner.status = "正在启动 ActForce…".to_string();
            inner.detail = None;
            inner.failure = None;
            inner.child = Some(child);
            inner.owned = true;
            inner.addr = Some(addr.clone());
            inner.started_at = Instant::now();
            inner.generation
        };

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
            let (state, addr) = {
                let inner = self.lock();
                (inner.state, inner.addr.clone())
            };
            match (state, addr) {
                (State::Running, Some(addr)) => format!("http://{addr}/"),
                _ => {
                    window::ensure_splash(app, self);
                    self.update_ui(app);
                    return;
                }
            }
        };

        window::open_main(app, self, &target);
    }

    fn spawn_child(&self) -> Result<Child, (FailureKind, String)> {
        let bin = self
            .bin
            .as_ref()
            .map_err(|error| (FailureKind::MissingBinary, error.clone()))?;
        let log_path = self.config.log_path();
        rotate_log(&log_path);
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|error| {
                (
                    FailureKind::SpawnFailed,
                    format!("打开日志 {} 失败：{error}", log_path.display()),
                )
            })?;
        let log_err = log.try_clone().map_err(|error| {
            (
                FailureKind::SpawnFailed,
                format!("复制日志句柄失败：{error}"),
            )
        })?;

        let mut command = Command::new(bin);
        command
            .env("ACTFORCE_HOST", "127.0.0.1")
            .env("ACTFORCE_PORT", self.config.port.to_string())
            .env("ACTFORCE_DATA_ROOT", &self.config.server_data_root)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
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
                format!("启动 {} 失败：{error}", bin.display()),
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

            match config::check_health(&addr) {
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
                    if elapsed > STARTUP_DEADLINE {
                        let detail = timeout_detail(&supervisor, "等待健康检查超时");
                        supervisor.fail(&app, FailureKind::Timeout, detail);
                        return;
                    }
                }
            }
        });
    }

    fn on_running(self: &Arc<Self>, app: &AppHandle, generation: u64, addr: String) {
        if self.config.web_dir.is_none() {
            self.fail(
                app,
                FailureKind::UiMissing,
                format!(
                    "ActForce 已在 {addr} 监听，但没有找到随包的前端产物（资源目录下的 web/）。\n日志：{}",
                    self.config.log_path().display()
                ),
            );
            return;
        }
        self.dispatch(app, move |supervisor, app| {
            {
                let mut inner = supervisor.lock();
                if inner.generation != generation || !inner.owned {
                    return;
                }
                inner.state = State::Running;
                inner.status = format!("运行中 · {addr}");
                inner.detail = None;
                inner.failure = None;
                inner.addr = Some(addr);
            }
            supervisor.update_ui(app);
            if !supervisor.config.hidden {
                supervisor.open_console_now(app);
                supervisor.show_first_run_credentials(app);
            }
        });
    }

    /// 首次启动把 admin 初始密码显示一次：桌面场景里用户看不到服务端 stdout。
    fn show_first_run_credentials(self: &Arc<Self>, app: &AppHandle) {
        let flag = self.config.data_root.join("credentials-shown");
        if flag.exists() {
            return;
        }
        let Ok(text) = self.read_credentials() else {
            return;
        };
        if std::fs::write(&flag, b"1").is_err() {
            return;
        }
        window::show_notice(app, "首次登录凭据", &text);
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
            inner.owned = false;
            CHILD_PID.store(0, Ordering::SeqCst);
            let exit_detail = match status {
                Some(status) => format!("actforce 已退出：{status}"),
                None => "actforce 已退出".to_string(),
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
                inner.status = format!("异常退出，{delay} 秒后重启");
                inner.detail = Some(exit_detail);
                (Some((Duration::from_secs(delay), inner.generation)), None)
            } else {
                let detail = with_log_tail(
                    &self.config.log_path(),
                    format!(
                        "{exit_detail}\n\n日志：{}",
                        self.config.log_path().display()
                    ),
                );
                (None, Some((kind, detail)))
            }
        };

        if let Some((delay, generation)) = retry {
            self.dispatch(app, |supervisor, app| {
                if let Some(window) = app.get_webview_window(MAIN) {
                    let _ = window.close();
                }
                window::ensure_splash(app, supervisor);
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
            inner.status = kind.copy().0.to_string();
            inner.failure = Some(kind);
            inner.detail = Some(with_log_tail(&self.config.log_path(), detail));
            inner.addr = None;
            inner.generation
        };
        crate::window::close_console_windows(app);
        // 超时/健康失败时子进程可能还活着；在后台清理，避免阻塞主线程。
        // 只清理本次 generation，避免用户点重试后误杀新启动的子进程。
        let supervisor = Arc::clone(self);
        std::thread::spawn(move || supervisor.kill_child_generation(Some(generation)));
        window::ensure_splash(app, self);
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
        let (state, addr) = {
            let inner = self.lock();
            (inner.state, inner.addr.clone())
        };
        let label = state.label(addr.as_deref());
        let _ = self.status_item.set_text(format!("状态：{label}"));
        if let Some(tray) = app.tray_by_id(TRAY_ID) {
            let _ = tray.set_tooltip(Some(format!("元力场 ActForce · {label}")));
        }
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
    with_log_tail(
        &supervisor.config.log_path(),
        format!(
            "{prefix}（{} 秒）。\n日志：{}",
            STARTUP_DEADLINE.as_secs(),
            supervisor.config.log_path().display()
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

fn with_log_tail(path: &Path, text: String) -> String {
    let tail = log_tail(path, 20);
    if tail.is_empty() {
        text
    } else {
        format!("{text}\n\n—— 日志末尾 ——\n{tail}")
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
