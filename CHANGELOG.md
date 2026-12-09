# Changelog

All notable changes to ActForce are documented here. Releases follow
[Semantic Versioning](https://semver.org/), the format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and every entry is written twice:
English first, then 中文（见每节末尾）。

## [Unreleased]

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
- The desktop app ships its own tool binaries (`agent-doc`, `aupage`, `tansearch`,
  `agent-image`, `agent-gui`, `ofd-file`), so document conversion, AuPage export, full-text
  search, image/OFD conversion and desktop automation work right after install. Windows builds
  get them too (CHM extraction stays Linux/macOS-only, the other document formats are unaffected).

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
- 桌面应用自带工具二进制（`agent-doc`、`aupage`、`tansearch`、`agent-image`、`agent-gui`、
  `ofd-file`），文档转换、AuPage 导出、全文检索、图片/OFD 转换与桌面自动化装完即可用。
  Windows 也一并提供（CHM 提取仅 Linux/macOS，其他文档格式不受影响）。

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
