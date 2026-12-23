# ActForce

> 中文名：**元力场**（产品线：元力场 → 元力场 Pro / Super，见 [docs/product-naming.md](docs/product-naming.md)）

## Overview

**Agent-first. The agent is the core — customers, social channels and teammates are what it reaches
out to. It connects to them directly, then assigns and executes the work on its own initiative.**

This is not a chat app with an agent bolted on, and not a copilot that waits for a prompt. The chat
UI, the file workspace and the desktop shell are all just views onto one thing: the agent. It keeps
working whether or not anyone is typing.

How the agent runs:

1. **Connects** — talks to customers, social media and internal members directly; no human relay.
2. **Decides** — turns raw conversations into what needs to happen next.
3. **Executes** — does the work itself: reads files, calls tools, produces artifacts.
4. **Assigns** — hands the rest to the right human or agent, with full context.
5. **Follows up** — tracks it until it is closed, then reports back.

- **Agent as the core** — the surrounding UI and channels are its senses and hands, not the product.
- **Proactive execution** — triggered by messages and channels, never by a prompt box.
- **The agent assigns the work** — collaboration stops being *people assigning tasks to people*,
  which is a deeper change than faster vibe coding.
- **Local-first** — single-user open-source build, ships as a desktop app.

## 简介

**以智能体为核心。** 客户、社交媒体与内部成员是智能体触达的对象：它直连这些真实对话，然后**主动**决定、
派活并执行。

它不是「聊天应用里塞了个 agent」，也不是等提示的 copilot。聊天界面、文件工作区、桌面壳都只是同一个东西的
不同视图——那个东西就是智能体。无论有没有人在打字，它都在运转。

智能体的运转方式：

1. **连接**：直接与客户、社交媒体、内部成员对话，不经过人转述。
2. **判断**：把原始对话转成「接下来该发生什么」。
3. **执行**：自己干活——读文件、调工具、产出结果。
4. **派活**：剩下的带着完整上下文交给合适的人或智能体。
5. **跟进**：盯到闭环，再回来汇报。

- **智能体是核心**：外围界面和渠道是它的感官和手脚，而不是产品本身。
- **主动执行**：由消息和渠道驱动，而不是由输入框驱动。
- **智能体派活**：协作不再是「人给人派活」，这比更快的 vibe coding 更根本。
- **本地优先**：开源单用户版，桌面应用开箱即用。

---

ActForce 开源单用户版：通用授权层 + 业务引擎 + 社区版二进制 + 公开 Web UI + 桌面壳 + 发行工具。

产品关系：

```text
actforce（免费入门，本仓库）
  └─→ actforce-super（私有企业版，独立仓库，依赖本仓库）
```

## 仓库结构

```text
crates/
  entitlement/     通用授权层（Entitlements / Provider / CommunityProvider）
  actforce-core/   业务引擎（auth / chat / skills / inference / file-service 接入）
  actforce/        社区版二进制，注入 CommunityProvider
  common/          通用工具
  agent-core/      AgentCore 引擎（技能/步骤）
  quickpi-*/       QuickPI 引擎（vendored，工具调用循环）
  quickpi/         QuickPI 的 ActForce 适配层
  file-service/    文件服务
  agent-crawl/     网页抓取
  agent-doc/       文档处理
  agent-gui/       桌面自动化
  agent-image/     图像处理
  aupage/          AuPage 渲染/导出
  ofd-file/        OFD 解析/转换
  tansearch/       全文检索 CLI
web/               公开 Web UI（AppShell + Entitlements）
packages/          共享前端包（chat-ui / file-manager）
docs/              产品与标准设计文档（AuPage 等）
app/               Tauri 桌面应用（推荐，随包分发服务端 + 前端）
desktop/           Electron 桌面壳（保留，需外部服务）
distribution/      Docker / 安装器发行文件（含 qsv vendor）
```

> qsv 二进制不提交 Git；Docker 构建前先运行 `distribution/docker/vendor/qsv/build.sh`。
>
> `viacli` 已拆分为独立开源项目：[zeaphoo/viacli](https://github.com/zeaphoo/viacli)，不再位于本仓库。

不包含 `actforce-super`、`super-license`、`agent-analysis`。

## 运行

### 后端

```bash
cargo run -p actforce
# http://127.0.0.1:5020/health
# GET /api/entitlements
```

环境变量：

```bash
ACTFORCE_HOST=0.0.0.0 \
ACTFORCE_PORT=5020 \
ACTFORCE_DATA_ROOT=./data \
cargo run -p actforce
```

AI 会话以 **pi v3 JSONL 会话文件**为唯一事实来源（`$ACTFORCE_DATA_ROOT/agent/sessions/`），
不再使用 SQLite `conversations`/`messages` 表；消息为结构化 `AgentMessage`（文本/思考/工具
调用与结果/附件），模型/思考等级/工具选择/引擎选择写入会话 entry。前端通过 REST 快照 +
`/stream` WebSocket 通道（`agent:<id>`、`sessions:status`）实时更新，支持历史分页、断线重连、
队列/压缩/中断恢复与每轮状态展示。

Agent 引擎是**会话级**的：新建会话默认 **QuickPI**（vendored 工具调用引擎，直接绑定持久化
v3 会话）；内置的 **AgentCore** 作为兼容引擎可通过 `POST /api/agent/{id}/command` 切换。
AI 会话、项目、文件/上传、artifact 与模型目录为**单用户本地接口**，不需要 identity/JWT
（频道、客服、连接器等仍保留原身份体系）。

模型配置在「设置 → 系统管理 → 模型」，支持在线服务的 API Key 与 OAuth 登录、本地兼容运行时
探测与一键连接、自定义端点接入、目录基线与上游发现、后台模型列表刷新/实时元数据缓存以及 provider
用量摘要；每个会话在会话文件中保留自己的模型选择，没有数据库模型时回退到
`LLM_BASE_URL` / `LLM_API_KEY` / `LLM_MODEL`。详见
[docs/online-llm-models.md](docs/online-llm-models.md)。

每轮 fodelta checkpoint 记录当轮改动文件，配合工具写入与附件产出聚合为会话 artifact（右侧面板
预览、回答下方文件 chips，不展示 diff）；`fodelta` 随桌面安装包分发（`FODELTA_BIN` 可覆盖），
缺失时自动关闭 checkpoint。统计数据固定在 `$ACTFORCE_DATA_ROOT/agent`（`ACTFORCE_AGENT_DIR`
可覆盖），不会触碰 pi 的 `~/.pi`；详见 [docs/chat-sessions.md](docs/chat-sessions.md) 与
[crates/quickpi/README.md](crates/quickpi/README.md)。

### 前端

```bash
cd web
pnpm install
pnpm dev     # http://127.0.0.1:5193，/api 代理到 5020
pnpm build   # 产物输出到 web/dist
```

前端结构：顶部导航（`/chat`、`/files`）+ 路由化设置（`/settings/*`）；支持中英双语与明暗主题，
构建基线 Chrome 84+。设计与样张见 `docs/frontend-redesign-spec.md`、`docs/mockups/`。

后端从仓库根目录读取 `web/dist`。

### 桌面

默认是 Tauri 桌面应用（`app/`）：随包分发 `actforce` 服务和前端产物，双击即用，不需要单独
启动后端或安装 Node。

```bash
./scripts/package-desktop.sh      # 当前平台：deb/AppImage、dmg、NSIS/MSI

# 开发
cargo build -p actforce && (cd web && pnpm install && pnpm build)
cd app && cargo tauri dev
```

详见 [app/README.md](app/README.md)（数据目录、端口、启动流程、随包依赖）。

旧的 Electron 壳 `desktop/` 保留但不再演进，需要单独跑后端：

```bash
cd desktop
pnpm install
pnpm dev:actforce    # 需先 cargo run -p actforce
pnpm build:actforce
```

### 发行

- 桌面应用：`scripts/package-desktop.sh` 本地产出安装包；推送 `v*` tag 由
  `.github/workflows/release.yml` 构建三平台安装包并创建 GitHub Release，说明取自
  `CHANGELOG.md`（英文在前、中文在后）
- `.github/workflows/ci.yml`：workspace 检查/测试、桌面壳测试与构建、前端构建
- `CHANGELOG.md`：每个版本对用户的变化与意义，发布前先补条目
- `distribution/docker/`：Docker 构建，镜像内包含 `qsv`（qsv 构建脚本在 `vendor/qsv/`）
- `distribution/installer/`：安装/升级工具

## 与 ActForce-Super 的关系

- 本仓库只包含开源/公共实现，不包含 license 管理、私有技能、企业 UI。
- 私有 `actforce_super` 通过 git 依赖本仓库的 `actforce-core` / `entitlement` / `actforce-web`，不复制公共代码。
- 依赖方向只能是 `actforce-super → actforce`，不反向。
