# Changelog

All notable changes to ActForce are documented here. Releases follow
[Semantic Versioning](https://semver.org/), the format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and every entry is written twice:
English first, then 中文（见每节末尾）。

## [Unreleased]

### Added

- **Session-based AI chat runtime**: AI conversations are stored as pi v3 JSONL session
  entries (structured messages, tool calls/results, thinking, settings, checkpoints) under
  the data root instead of SQLite messages; QuickPI drives the persisted harness directly
  and AgentCore stays available as a compatible engine. The chat API moves to
  `/api/sessions/*`, `/api/agent/*` and the `/stream` WebSocket bus, with history paging,
  reconnect snapshots, queues/compaction/retry/abort and interrupted-tool repair.
- **Single-user local chat APIs**: sessions, projects, directory browsing, file preview,
  uploads, artifacts and the model catalog no longer require identity/JWT; channels,
  support and connectors keep their existing identity model.
- **Session artifacts and per-turn checkpoints**: successful file-tool writes, fodelta
  checkpoint changes for each run and engine outputs are merged into a session artifact
  list and per-answer file chips; the right panel previews files (no diff view).
- **Pi-Star-aligned transcript UI**: assistant thinking blocks render as collapsible cards
  with previews, deferred full-content loading, per-block durations and a default-expanded
  preference; process details use persisted `collapsed`/`expanded`/`peek` folds with key
  migration, live turns open by default, final-answer splitting, complete process blocks
  and scroll anchoring; assistant headers show the resolved model name, streaming estimated
  tokens and tokens/s, plus usage stats and turn duration once complete.
- **Model setup redesign**: Models now opens with a connected-services overview and a unified
  Add service flow with Recommended / Local / Custom paths, Recommended / Common / All sections,
  search in the fixed toolbar, Show all, and `opencode-go` among the 8 recommended services;
  connected services stay in their tiers and overview cards no longer carry enable-all switches.
  Admins can sign in with OAuth for Anthropic, GitHub Copilot, OpenAI, OpenRouter, xAI, Kimi Code
  and Meta, probe and one-click connect local loopback runtimes (Ollama, LM Studio,
  llama.cpp/LocalAI/OpenAI-compatible, vLLM, SGLang), or configure custom endpoints with
  pre-discovery and manual-model fallback. Connecting imports the bundled catalog baseline,
  best-effort discovers upstream models, enables usable models, sets a default only when none
  exists, and reports a result summary with Start using / View models. Model lists refresh
  opportunistically in the background with per-provider freshness/backoff, cached snapshots and
  live metadata merged without overwriting admin overrides or deleting models; supported provider
  details show a usage summary. OAuth credentials are encrypted and admin-only; the Kimi icon now
  uses its black brand tile.
- **Live chat process group**: while a turn is waiting or responding, the bordered process group
  appears immediately with a ticking elapsed timer and the current phase (Waiting for model /
  Responding / compacting / queued messages); the streaming reply stays inside the live fold and
  moves below it as the final answer once settled. Peek controls stay hidden for short turns
  (3 or fewer messages), and live and settled folds share a stable key with preserved fold and
  scroll anchoring.

- The desktop shell speaks English and Simplified Chinese (following the system language;
  中文界面见下). The splash page and all failure diagnostics are translated, and the
  "still running, quit anyway?" dialog follows the language you picked inside the app.
- A renderer watchdog: the page beats once a second, and if the webview stops answering
  (a stuck script, not a server problem) the shell rebuilds the main window by itself
  instead of leaving a frozen window behind. It only acts on a visible, focused window,
  gives up to 3 rebuilds, then cools down for two minutes.

### Fixed

- **Chat streaming reliability**: the Vite dev server now proxies `/stream` over WebSocket,
  `message_end` updates are preserved, the first user prompt is broadcast to subscribers,
  prompts no longer time out on the client, and command settlement emits `agent_settled`,
  `prompt_done` and `prompt_error` without a duplicate manual `agent_end`.
- A single failed health check no longer stops a running server: the 60-second startup
  deadline now only applies while ActForce is still starting up.

### Changed

- **Closing the main window now quits ActForce.** The tray icon, its menu and the
  "keep running in the tray when the window closes" option are gone, as is "start at login"
  (a leftover login item is removed on first start). If a chat is still answering, closing the
  window asks first with a native dialog; Cancel leaves everything as it was.
- `desktop.toml` is schema 2 and only keeps `port`; the old `autostart` / `close_to_tray` keys
  are ignored and disappear on the next write.

### 新增

- **基于会话文件的 AI 对话运行时**：AI 会话改为存放在数据目录下的 pi v3 JSONL 会话
  （结构化消息、工具调用/结果、思考、设置与 checkpoint），不再使用 SQLite 消息表；QuickPI
  直接绑定持久化 harness，AgentCore 保留为兼容引擎。对话接口迁移到 `/api/sessions/*`、
  `/api/agent/*` 与 `/stream` WebSocket 总线，支持历史分页、断线重连快照、队列/压缩/重试/
  中止以及中断工具修复。
- **单用户本地对话接口**：会话、项目、目录浏览、文件预览、上传、artifact 与模型目录无需
  identity/JWT；频道、客服与连接器保持原有身份模型。
- **会话 artifact 与每轮 checkpoint**：合并成功的文件工具写入、每轮 fodelta checkpoint
  改动与引擎产出，生成会话 artifact 列表和回答下方文件 chips；右侧面板预览文件（不展示 diff）。
- **对齐 Pi-Star 的 transcript UI**：助手思考块以可折叠卡片展示，含预览、延迟加载完整内容、
  逐块耗时与默认展开偏好；处理过程支持持久化的 `collapsed`/`expanded`/`peek` 三态与 key 迁移，
  live turn 默认展开，最终答案从过程块中拆分，完整渲染过程块并在折叠切换时保持滚动锚点；
  助手消息头显示解析后的模型名，流式时显示估算 token 数与 t/s，完成后显示 usage 统计与耗时。
- **模型设置重做**：Models 设置默认显示已连接服务概览与统一的「添加服务」流程（推荐 / 本地 /
  自定义三条路径、Recommended / Common / All 三区块、固定工具栏搜索、显示全部，以及 8 个推荐
  服务中的 `opencode-go`）；已连接服务留在各自层级，概览卡片不再带启用全部开关。管理员可通过
  OAuth 登录 Anthropic、GitHub Copilot、OpenAI、OpenRouter、xAI、Kimi Code 与 Meta，探测并
  一键连接本机回环运行时（Ollama、LM Studio、llama.cpp/LocalAI/OpenAI-compatible、vLLM、
  SGLang），也可配置自定义端点并支持预发现与手动模型兜底。连接会导入内置目录基线、尽力发现上游
  模型、启用可用模型、仅在无默认模型时设置默认，并用「开始使用 / 查看模型」确认结果。模型列表
  按 provider 在后台机会式刷新，带新鲜度/退避、快照缓存与实时元数据合并，不覆盖管理员手动覆盖
  字段也不删除已有模型；受支持 provider 的详情显示用量摘要。OAuth 凭据加密保存且相关接口仅
  管理员可用；Kimi 图标改为黑色品牌底。
- **对话处理过程实时展示**：回合等待或响应时立即显示带边框的处理过程组，含实时走动的耗时与
  当前阶段（等待模型 / 正在响应 / 压缩 / 排队消息）；流式回答留在 live 折叠区内，完成后作为
  最终回答拆分到折叠区下方。短回合（3 条消息及以内）隐藏 peek 控件，live 与 settled 折叠区
  使用稳定 key 并保持折叠与滚动锚点。

- 桌面壳支持英文和简体中文（跟随系统语言），splash 页和全部失败提示都会翻译；
  「还有会话在跑，仍要退出？」的确认框跟随你在界面里选的语言。
- 渲染器看门狗：页面每秒心跳一次，WebView 卡住（脚本死循环，而非服务端问题）时由壳
  自动重建主窗口，而不是留一个假死的窗口。只在主窗口可见且获得焦点时判定，最多连续
  重建 3 次，之后冷却两分钟。

### 修复

- **对话流式可靠性**：Vite 开发服务器补上 `/stream`（含 WebSocket）代理，修复 `message_end`
  更新被覆盖、首条用户 prompt 未广播、客户端 prompt 超时的问题；命令收尾依次发出
  `agent_settled`、`prompt_done` 与 `prompt_error`，不再重复手动发 `agent_end`。
- 服务已经跑起来之后，一次健康检查失败不再把进程杀掉：60 秒启动期限只在启动阶段生效。

### 变更

- **关闭主窗口现在就是退出 ActForce。** 托盘图标、托盘菜单和「关闭窗口时最小化到托盘」一起
  下线，「开机自启动」也一并取消（遗留的登录项会在启动时摘掉）。如果还有对话正在回答，关窗
  会先弹原生确认框；点「取消」则窗口和运行状态原样保留。
- `desktop.toml` 升到 schema 2，只保留 `port`；旧的 `autostart` / `close_to_tray` 会被忽略，
  下次写回时消失。

## [0.1.0] - 2026-12-08

### Added

- **Desktop app (Tauri)** for Linux, macOS and Windows. One installer ships the ActForce server,
  the web UI and `agent-doc`, so there is nothing else to install or start: launch the app and it
  serves and opens ActForce itself. Includes a tray menu (open, restart service, start at login,
  keep running when the window closes), single-instance behavior, and a one-time dialog with the
  initial admin password.
- `scripts/package-desktop.sh` builds the installers (deb / AppImage, dmg, NSIS / MSI), and
  `CHANGELOG.md` records what each release changes for users.
- CI checks the workspace, the desktop shell and the web build; pushing a `v*` tag builds all
  installers and publishes a GitHub Release whose body comes from this file.
- macOS installers are signed with a Developer ID certificate and notarized by Apple, so
  Gatekeeper opens them without the "unidentified developer" workaround.
- Markdown→PDF carries its own CJK fonts (Noto Sans CJK SC subset + Droid Sans Fallback),
  so exports look the same on machines without Chinese fonts, and Chinese text inside code
  blocks no longer renders as `???`.
- The desktop app ships its own tool binaries (`agent-doc`, `aupage`, `tansearch`,
  `agent-image`, `agent-gui`), so document conversion, AuPage export, full-text
  search, image/OFD conversion and desktop automation work right after install. Windows builds
  get them too (CHM extraction stays Linux/macOS-only, the other document formats are unaffected).
- PDF and document handling is pure Rust: PDF→image and page counts use `hayro` (Type 1 fonts
  such as LaTeX/PostScript PDFs now rasterise correctly, no more stray spaces), `.xls`/`.ods`
  are read by `calamine`, `.odt`/`.odp` by `zip` + XML. `agent-image` also got 6 MB smaller.

### Removed

- External tool dependencies are gone: `pandoc`, `mutool`/`pdftoppm`, `pdfinfo`, `fc-match`
  and LibreOffice (`soffice`). `agent-image pdf2img` and `agent-doc convert` no longer take
  `--backend`; Markdown→PDF, PDF→image and XLS/ODS/ODT/ODP extraction always use the local
  implementation.
- Legacy binary `.doc` / `.ppt` files are no longer converted: the error asks to save them as
  `.docx` / `.pptx` first.

### Changed

- The desktop app stores its data in the platform's application-data directory
  (`net.actforce.app/data`) instead of the current working directory. Data survives upgrades and
  the location is writable on every platform, including macOS bundles and Windows installs.
- `GET /health` now returns `name` and `version` alongside `status`, so clients can tell whether
  the service on a port really is ActForce. The previous fields are unchanged.
- The legacy Electron shell (`desktop/`) still works; its default URL now points at the server's
  default port (5020) instead of a port nothing listens on.

### Fixed

- SIGTERM now starts the same graceful shutdown as Ctrl+C, so stopping the server no longer leaves
  a `llama-server` / inference process behind. `docker stop`, systemd and the desktop app all
  benefit.
- The desktop shell never shows a foreign page when the port is taken: it attaches to the ActForce
  instance already listening there, or explains the conflict and offers a retry.

### 新增

- **桌面应用（Tauri）**：Linux / macOS / Windows 安装包内自带 ActForce 服务、前端和 `agent-doc`，
  装上双击即可使用，不需要 Node、终端或单独启动后端。带托盘菜单（打开、重启服务、开机自启、
  关闭窗口后继续运行）、单实例和一次性的管理员初始密码提示。
- `scripts/package-desktop.sh` 一键构建安装包（deb / AppImage、dmg、NSIS / MSI）；
  `CHANGELOG.md` 记录每个版本对用户的变化。
- CI 检查 workspace、桌面壳与前端构建；推送 `v*` tag 会自动构建各平台安装包并创建 GitHub
  Release，Release 说明取自本文件。
- macOS 安装包使用 Developer ID 证书签名并经 Apple 公证，不再出现「无法验证开发者」拦截。
- Markdown→PDF 自带中文字体（Noto Sans CJK SC 子集 + Droid Sans Fallback），没有中文字体的
  机器上导出一致，代码块里的中文也不再变成 `???`。
- 桌面应用自带工具二进制（`agent-doc`、`aupage`、`tansearch`、`agent-image`、`agent-gui`），
  文档转换、AuPage 导出、全文检索、图片/OFD 转换与桌面自动化装完即可用。
  Windows 也一并提供（CHM 提取仅 Linux/macOS，其他文档格式不受影响）。
- PDF 与文档处理全部改为纯 Rust：PDF→图片与页数用 `hayro`（Type 1 字体的 LaTeX/PostScript
  文档也能正确渲染，不再多空格），`.xls`/`.ods` 用 `calamine`，`.odt`/`.odp` 用 `zip` + XML。

### 移除

- 去掉外部工具依赖：`pandoc`、`mutool`/`pdftoppm`、`pdfinfo`、`fc-match` 与 LibreOffice
  （`soffice`）。`agent-image pdf2img` 与 `agent-doc convert` 不再有 `--backend` 参数；
  Markdown→PDF、PDF→图片、XLS/ODS/ODT/ODP 提取始终走本地实现。
- 不再转换旧版二进制 `.doc` / `.ppt`：报错会提示先另存为 `.docx` / `.pptx`。

### 变更

- 桌面版数据改放在系统应用数据目录（`net.actforce.app/data`），不再依赖启动时的工作目录：
  升级不丢数据，macOS 应用包和 Windows 安装目录下也都可写。
- `GET /health` 在 `status` 之外增加 `name` 与 `version`，客户端可以确认端口上的服务是不是
  ActForce；原有字段不变。
- 旧的 Electron 壳（`desktop/`）仍可用，默认地址改为服务端默认端口 5020（原来指向一个没有
  程序监听的端口）。

### 修复

- SIGTERM 现在走与 Ctrl+C 相同的优雅关闭流程，停止服务不再遗留 `llama-server` / 推理进程；
  `docker stop`、systemd 与桌面应用一并受益。
- 端口被占用时桌面壳不会加载陌生页面：已有 ActForce 就直接接管，是别的程序就明确报错并提供
  重试。
