# ActForce

> 中文名：**元力场**（产品线：元力场 → 元力场 Pro / Super，见 [docs/product-naming.md](docs/product-naming.md)）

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
  teamchat/        团队聊天服务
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

Agent 引擎是**会话级**的：记录在 `conversations.agent_backend`，新建会话默认
**QuickPI**（vendored 工具调用引擎）；内置的 **AgentCore** 可按会话切换（暂无 UI/环境变量）。

在线大模型也是**会话级**的：管理员在「设置 → 系统管理 → 模型」配置 provider/model，
每个会话通过 `conversations.llm_model_id` 保留自己的选择。没有数据库模型时回退到
`LLM_BASE_URL` / `LLM_API_KEY` / `LLM_MODEL`。详见 [docs/online-llm-models.md](docs/online-llm-models.md)。

QuickPI 的状态固定写在 `$ACTFORCE_DATA_ROOT/agent`（`ACTFORCE_AGENT_DIR` 可覆盖），
不会触碰 pi 的 `~/.pi`；详见 [crates/quickpi/README.md](crates/quickpi/README.md)。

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
