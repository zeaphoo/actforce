# ActForce 桌面应用（Tauri）

ActForce 的跨平台桌面壳：启动并守护本地 `actforce` 服务，然后用系统 WebView 打开它的
Web UI。壳本身不实现业务逻辑，所有功能都来自 `crates/actforce-core`。

> 仓库里还有 `desktop/`（Electron）壳，保留但不再演进；新功能只加到 `app/`。

## 结构

```text
app/
  src/main.rs        入口：单实例、偏好、监督器、退出事件
  src/config.rs      数据目录、端口、actforce 定位、前端资源目录、/health 探测
  src/supervisor.rs  spawn / 健康确认 / 崩溃退避重启 / 退出清理 / 日志轮转
  src/window.rs      splash、主窗口、新窗口与外链、关窗守卫、状态注入
  src/quit.rs        关窗即退出：有会话在跑时弹原生确认框
  src/watchdog.rs    渲染器看门狗：页面主线程卡死时重建主窗口
  src/i18n.rs        壳自己的文案（en / zh-CN）
  src/http.rs        只读 loopback 的极简 HTTP 客户端
  src/commands.rs    仅 splash 可调用的桌面动作
  src/prefs.rs       <data_root>/desktop.toml（v2 起只有 port）
  src/desktop.rs     壳自己的诊断日志 desktop.log
  ui/                splash 页（打包时编进二进制）
  icons/             tauri icon 生成的各平台图标
```

## 运行时布局

| 路径 | 内容 |
| --- | --- |
| `~/.local/share/net.actforce.app`（Linux）/ `~/Library/Application Support/net.actforce.app`（macOS）/ `%APPDATA%\net.actforce.app`（Windows） | 壳的数据目录：`desktop.toml`、`actforce.log`、`desktop.log` |
| `<app data>/data` | 传给 `actforce` 的 `ACTFORCE_DATA_ROOT`：`actforce.db`、技能、附件、`admin_password.txt` |
| `<resources>/bin/actforce` | 随包分发的服务端二进制 |
| `<resources>/web` | 随包分发的前端产物（`ACTFORCE_PUBLIC_DIR`） |

发布构建的查找顺序是「可执行文件同目录 → `<resources>/bin` → 资源目录」，不会从 `PATH`
里随便捡一个 `actforce`；debug 构建额外查仓库 `target/{debug,release}` 和 `PATH`。

壳传给子进程的环境变量：`ACTFORCE_HOST=127.0.0.1`、`ACTFORCE_PORT`、`ACTFORCE_DATA_ROOT`、
`ACTFORCE_PUBLIC_DIR`、`PATH`（前置 `<resources>/bin`）。

## 启动流程

1. 端口上已有 ActForce（`GET /health` 返回 `{"name":"actforce"}`）→ 直接接管，不重复启动，
   退出时也不会杀掉它。
2. 端口被别的程序占用 → splash 报「端口已被其他程序占用」，不会加载陌生页面。
3. 否则 spawn `actforce`，每 300ms 探测 `/health`，60 秒内就绪就关掉 splash 打开主窗口。
4. 子进程意外退出 → 1/2/4/8/16 秒退避重启，最多 5 次；端口冲突和无权限不重试。
5. 关闭主窗口就是退出：先问服务端 `GET /api/desktop/running` 有没有会话在跑，有则弹
   原生确认框（取消则窗口原样保留）；确认后 SIGTERM 整个进程组，8 秒后 SIGKILL。
6. 主窗口加载后，注入脚本每秒 `POST /api/desktop/alive?client=main`。看门狗只在主窗口
   可见、未最小化且获得焦点时判定；超过 8 秒没心跳就销毁并重建主窗口（新窗口 = 新的
   WebContent 进程），连续重建 3 次后改为 120 秒冷却。

`desktop.toml` 里的 `port` 决定 webview 的 origin（`http://127.0.0.1:6173`），改端口会重置
登录态与前端本地存储。

壳的两个回环端点都不需要鉴权（登录页在建立 cookie 之前就要能心跳）：

| 端点 | 用途 |
| --- | --- |
| `POST/GET /api/desktop/alive?client=main&lang=zh-CN` | 渲染器心跳；GET 返回 `{"ageMs":…}` 供看门狗判定 |
| `GET /api/desktop/running` | 退出前的运行中会话列表 + 页面语言，供关窗确认框使用 |

壳的文案跟随系统 locale（`sys-locale`）：`en` 与 `zh-CN` 两种，与 Web UI 的 `locales/`
一致（UI 没有繁体，壳也不做）。splash 出现在主窗口之前，只能按系统语言；关窗确认框
改用页面上报的 `actforce-lang`，这样用户在界面里改过语言后，确认框跟界面一致。

首次启动的 admin 初始密码由服务端写入 `<app data>/data/admin_password.txt`；splash 上的
「登录凭据」按钮会把它显示出来。

## 开发

```bash
# 服务端 + 前端
cargo build -p actforce
(cd web && pnpm install && pnpm build)

# 桌面壳（debug 会自动找仓库 target/debug/actforce 和 web/dist）
cd app && cargo tauri dev
```

只想改前端时，把壳指向 Vite（仅 debug 生效，跳过 spawn 与健康检查）：

```bash
# 后端照常起在你自己的端口上（Vite 的 /api 代理指向 5020）
ACTFORCE_PORT=5020 cargo run -p actforce
(cd web && pnpm dev)
ACTFORCE_DESKTOP_URL=http://127.0.0.1:5193 cargo tauri dev
```

这种模式下壳不拥有后端：退出时不会杀它。心跳与退出前查询仍走 dev URL 的
`/api`（Vite 代理到后端），所以看门狗和“还有会话在跑吗”在开发时同样生效；只有
dev URL 是远程地址或 `https` 时才停用（壳的极简 HTTP 客户端没有 TLS）。

## 打包

```bash
./scripts/package-desktop.sh                 # 当前平台
TAURI_BUNDLES=deb ./scripts/package-desktop.sh
SKIP_UI_BUILD=1 SKIP_SERVER_BUILD=1 ./scripts/package-desktop.sh
```

脚本会构建 `web/dist`、`cargo build --release -p actforce`（以及 `agent-doc`），把它们暂存到
`app/.bundle-stage/{bin,web}`，再用 `--config .bundle-resources.json` 注入
`bundle.resources` 后调用 `cargo tauri build`。产物（deb/AppImage/dmg/NSIS/MSI）复制到
`dist/desktop/`。

## 随包依赖

`<resources>/bin` 里随包分发这些二进制（桌面壳会把该目录前置到子进程的 `PATH`）：

| 二进制 | 作用 | 谁调用 |
| --- | --- | --- |
| `actforce` | 服务端 | 桌面壳 |
| `agent-doc` | 文档抽取/转换（docx、pdf、ofd… → md/csv） | 服务端文件处理、markdown 导出；agent |
| `aupage` | AuPage 导出（html/pdf/png） | 服务端 `/api/aupage`；agent |
| `tansearch` | 全文索引与检索 | 服务端文件索引；agent |
| `agent-image` | 图片/PDF/OFD 转换（pdf2img、ofd2img、切图） | agent |
| `agent-gui` | 桌面自动化（鼠标/键盘/截图/剪贴板/pty） | agent |

`ofd-file` 只作为**库**被 `agent-doc` / `agent-image` 链接（OFD 解析已内置），它的 CLI 没有调用
方，因此不随包。

另外 `web/` 是前端产物，编进资源目录由服务端以 `ACTFORCE_PUBLIC_DIR` 提供。

仍依赖系统安装（缺失时对应功能降级，不影响启动）：

- `qsv`（agent 表格工具）、`llama-server`（本地推理模型）
- 文档与 PDF 处理**不再需要** `pandoc` / `mutool` / `pdftoppm` / `pdfinfo` / `fc-match` /
  LibreOffice：Markdown→PDF 用内嵌字体（Noto Sans CJK SC 子集 + Droid 兜底），PDF→图片与页数
  用 `hayro`（纯 Rust，Type 1 字体也渲染正确），`.xls`/`.ods` 用 `calamine`，
  `.odt`/`.odp` 用 `zip` + XML。旧版二进制 `.doc` / `.ppt` 需要先用 Word/WPS 另存为
  `.docx` / `.pptx`。
- `google-chrome` / `chromium`（`aupage` 的高质量 PDF 渲染路径，缺失时走 native 回退）
- `git`、`rg`、`jq`、`node`、`python`（agent 的 bash 白名单）

## 计划中的随包运行时

安装包目前只带上面这些自家工具；agent 日常依赖的 `git` / `rg` / `fd` / `node` / `python` 仍靠
系统。下一步把它们也随包带上，Windows 额外随包 **MinGit**（自带 `usr/bin/bash.exe`）：今天
Windows 用户没装 Git for Windows 时，agent 的 bash 工具会直接 `ShellUnavailable`，因为
`quickpi-tools` 的 shell 探测没有 `cmd.exe` 回退。

版本钉法（`packaging/tools.json`）、目录布局、PATH/环境变量注入（`PI_STAR_GIT_HOME` /
`PI_STAR_BASH`）、许可证与验收标准见
[openspec/changes/desktop-bundled-runtime](../openspec/changes/desktop-bundled-runtime/proposal.md)。

明确不做：**qsv 暂不随包**——需要 polars（Linux musl 下 `qsv` 单文件 44 MB），且官方 x86_64
预编译按 `x86-64-v3`（AVX2/FMA/BMI）编译，老 CPU 与保守 CPU 模型的虚拟机会 SIGILL；另外 Docker
里钉的是 12.0.0，上游已到 30.0.0，版本漂移要单独处理。

## 与 pi-star 桌面壳的差异

借鉴自 [pi-star](https://github.com/zeaphoo/pi-star) 的 `app/`：单实例、splash 状态注入、
端口冲突分类、崩溃退避重启、进程组清理、关窗退出（含运行中会话确认）、渲染器看门狗、
壳文案多语言都保持一致。差异只有两处：

- 语言只有 en / zh-CN（Web UI 的 `locales/` 只有这两种，壳跟着走，避免“壳繁体、界面简体”）；
  pi-star 多一个 zh-TW。
- 看门狗在 dev URL 指向远程 / `https` 时停用（没有 TLS 客户端，也够不到那个后端的
  loopback）；本机 Vite 开发服务器会被识别，`/api` 代理后照常工作。pi-star 没有这个
  额外的 dev 入口。

## 签名与公证

macOS 安装包在 CI 里签名并公证，用到的仓库 secrets（名称与 pi-star 一致）：

| Secret | 用途 |
| --- | --- |
| `MAC_SIGN_IDENTITY` | Developer ID Application 身份名；设置后 `package-desktop.sh` 只产出 `.app`，交给 `scripts/notarize-mac.sh` 签名、公证并重建 dmg |
| `MAC_CERT_P12_BASE64` / `MAC_CERT_PASSWORD` | 导入临时 keychain 的签名证书 |
| `MAC_NOTARY_API_KEY_ID` / `MAC_NOTARY_API_ISSUER_ID` / `MAC_NOTARY_API_KEY_P8_BASE64` | App Store Connect API key，供 `notarytool` 公证 |

没有这些 secrets 时，macOS 产物退化为未签名的 dmg（本地开发就是这样）。Windows 安装包
目前未做代码签名。

## 已知限制

- Windows 安装包未签名，首次运行需要「更多信息 → 仍要运行」。
- Windows 构建不含 CHM 提取（`chmlib` 的 C 构建在 MSVC 下传扩展路径给 `cl.exe` 会失败），
  其余文档格式不受影响；Linux/macOS 构建包含 CHM。
- 目前**没有随包 bash / node / python / git**：Windows 上 agent 的 bash 工具需要用户自己装
  Git for Windows；三平台的 `node` / `python` / `rg` / `fd` 同理。见上面「计划中的随包运行时」。
