# ActForce 前端重构前置分析（对比 agentforce/web-mega）

> **后续设计已按 2026-12-02 决策收敛**：不做工作区/执行手册/数据集，改为顶部导航 + 可扩展聊天类型 + en/zh + 暗色。
> 落地规格见 [`frontend-redesign-spec.md`](./frontend-redesign-spec.md)；本文保留为现状分析与问题证据。

> 版本：2026-12-02  
> 对象：`actforce/web`（含 `packages/*`）与 `agentforce/web-mega`  
> 目的：在动手重新设计前，先把两个前端的定位、架构、交互范式与工程现状讲清楚，给出可执行的取舍结论。

---

## 0. 结论摘要

1. **actforce/web 不是"另一个前端"，它就是 agentforce/web 的同一份代码**：`agentforce/web/src` 与 `actforce/web/src` 除 `lib/AppConfigContext.jsx` 一处外逐字节相同（依赖声明差异：workspace 引用 + `lowlight` 锁版本）。所以 actforce 前端的问题 = 老版 actforce/agentlite 前端的原生问题，不是新引入的。
2. **web-mega 是同一产品族的"多用户商业版"前端**：188 个文件、4.27 万行，覆盖工作区/个人双作用域、执行手册（文档式 Agent 工作流）、数据集、智能盘、Agent 知识库、连接、频道、模型部署、系统管理。它的 IA（顶部导航 + 页面级路由）和设计系统明显比 actforce 成熟，但工程债同样严重。
3. **两者是"互补短板"**：actforce 的**聊天内核更强**（WebSocket 多路复用、步骤状态、排队位次、推理健康、AuPage 产物预览、附件预览、服务端权威消息）；web-mega 的**应用外壳更强**（路由、页面 IA、设计系统、权限/工作区上下文、公开分享页）。重新设计应当是"用 web-mega 的壳 + actforce 的聊天内核 + 统一的 UI 包"。
4. **不能直接搬 web-mega**：它绑定了一套 actforce-core 不存在的后端（workspaces / playbooks / datasets / smartdisks / agent_knowledge / connections / channels / langpower / license），且自带大量反模式（本地存储聊天记录、个人/工作区页面成对复制、4 套主题散落三处写入、i18n 半成品、`window.confirm/alert`、巨型页面）。
5. **重构优先解决的是"壳"而不是"聊天"**：actforce 目前没有路由（`useState` 切视图）、没有全局导航、管理后台是 80vh 弹窗、文件管理是整页替换、主题/暗色/i18n 均未落地。这些是"重新设计"收益最大的部分。
6. **兼容面必须保留**：`actforce-web` 是被 `actforce_super/web` 作为包依赖的（`main: src/index.js`，导出 App/Provider/工具 + `extensions` 注入 + `index.css` + tailwind 扫描 `node_modules/actforce-web`）。任何重构都要先冻结这层契约；另外社区版要求 Chrome 68+（vite legacy），web-mega 已放弃 legacy，不能照抄其构建配置。

---

## 1. 分析范围与方法

| 对象 | 路径 | 说明 |
|---|---|---|
| 社区版前端 | `actforce/web` | React 18 + Vite 5 + Tailwind 3，聊天/文件/管理 |
| 共享包 | `actforce/packages/chat-ui`、`packages/file-manager` | 聊天原语、文件管理组件 |
| 企业版壳 | `actforce_super/web` | 仅 391 行，组合 `actforce-web` 并注入许可证扩展 |
| 商业版前端 | `agentforce/web-mega` | React 18 + Vite 6 + Tailwind 3，多工作区全功能 |

方法：源码通读（入口/路由/布局/关键 feature）、依赖与规模统计、静态检查式检索（死代码、原生 `confirm/alert`、硬编码中文、`fetch` 与 `request` 混用）、构建产物大小对比。**未**做运行时 UI 走查与性能采样，视觉结论以代码中的布局类名为依据。

---

## 2. 三个前端的真实关系

```text
agentforce（同族产品仓库）
├─ crates/actforce-core   ← 单用户引擎（chat/files/skills/prompts/aupage/inference/auth）
├─ web/                   ← 老前端（单用户，chat-centric）
├─ web-mega/              ← 多用户商业前端（workspaces/playbooks/datasets/...）
└─ crates/actforce-mega   ← 多用户后端（PG/RBAC）

actforce（开源单用户发行版）
├─ crates/actforce-core   ← 同上（复用）
├─ web/                   ← 与 agentforce/web 同源（逐字节相同，仅依赖声明不同）
└─ packages/{chat-ui,file-manager}

actforce_super（私有企业版）
└─ web/                   ← 依赖 actforce-web 包，注入 adminTabs/banners/accessFallback
```

关键推论：

- `agentforce/web` 与 `actforce/web` 是同一份代码的两个包装，**对 actforce 前端的批评同样适用于 agentforce/web**。
- web-mega 是"另一条产品线的成品"，可借鉴其**信息架构与设计系统**，但其**业务页面和后端契约不可直接复用**。
- actforce-core 的 API 面（见 `crates/actforce-core/src/app.rs`）只有：auth、chat(WS)、config、quick-prompts、skills、disks/文件、inference、aupage、markdown、entitlements、system metrics。**没有 workspace/playbook/dataset**。所以重新设计的功能边界应以"单用户 + 可选授权层"为准。

---

## 3. 规模与依赖对比

| 维度 | actforce/web | agentforce/web-mega |
|---|---|---|
| 源文件（src） | 42（其中 34 个组件） | 188 |
| 代码行（src） | 9,419 | 42,721 |
| 共享包 | chat-ui 892 + file-manager 4,673 | 无（全内聚） |
| 最大单文件 | `Thread.jsx` 1,363 / `threadStore.js` 682 | `WorkspaceSettings.jsx` 1,652 / `WorkspaceDatasetHome.jsx` 877 |
| 路由 | 无（`activeView` 状态切换） | `react-router-dom` v7，两级嵌套 |
| 状态 | 单 store（`threadStore`，zustand） | 27 个 store 文件 |
| 主题 | 1 套（橙色主色），`.dark` 变量存在但无切换 | 4 套（palace/morning/claude/astro）× 亮暗，三处写入 |
| i18n | 无 | i18next + 2 语言包（227 key），但 993 处中文硬编码 |
| UI 原语 | 3 个（button/dropdown-menu/number-input），其余手写 | 12 个 Radix 封装；另有 file-manager 自带 15 个 |
| 运行时依赖 | 33 | 79（tiptap×28、shiki、katex、codemirror、react-data-grid、echarts…） |
| 构建目标 | Chrome ≥ 68（vite legacy + core-js） | 现代浏览器（Vite 6 + SWC，无 legacy） |
| 产物 | `dist` 8.6MB（含 legacy 双份） | `dist` 14MB（无 legacy） |
| ESLint | 无 | 有（`no-unused-vars` 等） |
| 测试 | 无 | 无 |
| TypeScript | 无 | 无 |

**依赖级问题**：file-manager 自身依赖 `lucide-react ^1.7.0`、`i18next ^26`、`xlsx 0.18`、`docx-preview`，与 web 的 `lucide-react ^0.453`、`i18next 25` 形成双版本；它同时自带 Toast/Dialog/i18n/Zustand 一套"子应用运行时"，与宿主完全并行。

---

## 4. web-mega 解剖

### 4.1 启动链路

`src/main.jsx` → `App.jsx`：

- `App` 负责：主题初始化（读 `workspace-theme:*` / `personal-theme` / 后端 `default_theme`）、`fetchUserInfo`、全局聊天 WS 连接（`chatWsStore`）、创建 router（`useMemo(createBrowserRouter)`）。
- Provider 顺序：`LanguageProvider` → `ConfigInitializer`（阻塞式加载 `/api/config/app`）→ `data-theme` 容器 → `ToastContainer` → `RouterProvider`。
- 没有全局错误边界；`ConfigInitializer` 自己做失败页。

### 4.2 路由与信息架构

```text
/                        → Home（落地页）
/p/:slug                 → 公开智能盘（免登录分享页）
/login, /register
/onboarding
/home/*                  → PersonalHome（个人作用域，二级菜单 + 内嵌 Routes）
/sysadmin/*              → SysAdminLayout（左侧栏 8 个管理页）
/workspace/:workspaceId/*→ WorkspaceLayout（顶部导航 + DynamicRoutes）
   chat / playbooks / playbooks/:id / datasets / datasets/:id
   smartdisks / smartdisks/:id / agent-knowledge / connections
   apps / channels / channels/:id   （dev_features_enabled 才出现）
```

特点：

- **URL 即状态**：详情页、筛选、路径（`?path=`）都在 URL 上；可刷新、可分享、可后退。
- **三个平行壳**：个人（顶部 nav）、工作区（顶部 nav）、系统管理（左侧栏）各写一套顶栏/主题/语言/用户菜单，重复度高（`SysAdminLayout.jsx` 253 行几乎全是复制）。
- `DynamicRoutes` 名字叫动态，实际是**静态映射表**；`RouteProvider` 是空壳（注释"不再加载动态路由"）。
- 存在未定义引用：`WorkspaceHome.jsx:239` 调用了从未导入/定义的 `getComponentByName`，只要 `activeMenuAction` 非空就抛 ReferenceError（当前无人给它赋非空值，属"死路径 + 定时炸弹"）。

### 4.3 布局体系

- 顶栏固定 `h-10`（40px，`bg-primary`），左侧品牌 + 导航 Tab，右侧主题/语言/用户/工作区合并菜单。
- 内容区 `flex-1 overflow-auto`，页面自己决定 padding；聊天的最大宽度用三种魔法值：用户气泡 `min(36rem,80%)`、助手 `min(64rem,85%)`、输入区 `min(48rem,95%)`。
- 大量 `min-w-0 min-h-0`（全仓 193 处）说明 flex 嵌套过深、缺少统一滚动容器约定。
- 响应式只有 96 处断点类，移动端基本不可用（顶栏 + 6 个 Tab 直接溢出）。

### 4.4 功能清单（页面级）

| 域 | 页面/组件 | 规模 | 备注 |
|---|---|---|---|
| 聊天 | `ChatView` + `ChatInput` | 518 + 267 | 会话切换用 header 里的 `Select`，不是侧栏 |
| 个人 | `PersonalHome` | 774 | 内含 chat/playbooks/datasets/files/agent-knowledge/connections/usage/manual 子路由 |
| 工作区 | `WorkspaceLayout` | 547 | 顶栏 + DynamicRoutes |
| 执行手册 | `Playbook` + `BlockEditor` + 6 个自定义块 | 773 + 741 + ~3.6k | **文档式 Agent 工作流**：tiptap 文档里嵌 AgentTask/Chart/DataTable/InputForm/Scheduler/KnowledgeBase 块 |
| 数据 | Datasets 管理/详情 | 253/877 | 上传、预览、表格 |
| 文件 | SmartDisk 管理/浏览/门户/文档编辑 | ~4k | 含公开分享门户 `/p/:slug` |
| 知识库 | AgentKnowledge（个人/工作区/系统） | 372/419/384 | 三份近似实现 |
| 系统管理 | 用户/工作区/基础配置/个性化/模型/部署/知识库/状态/许可证 | 1.6k+ | 每个都是独立页面 |
| 模型部署 | `langpower/*` | ~2.4k | 本地推理引擎/模型/文件管理 |
| 频道/应用 | Channels/Apps/ChatWindow | 821 | 复用 chatWsStore，dev 开关控制 |

### 4.5 数据层

- `src/utils/api.js`：手写 `request.get/post/put/delete` + 超时 + 统一错误对象（`errno/errmsg/detail`），401 时清 storage 并跳 `/login`。
- 但仍有 **38 处直接 `fetch`**（上传、流式、SSE、文件下载），与 155 处 `request.*` 混用；鉴权头、错误提示、超时策略各不相同。
- 27 个 store 各自直连 API，无缓存/失效策略；页面 mount 即拉数据，重复请求常见。
- `authStore`：token 存 localStorage，密码 MD5（`crypto-js/md5`），60s 心跳 + visibility 复验；`persist` 只存 token。
- `chatStore`：**把会话与最近 50 条消息持久化到 localStorage**（`name: 'chat-storage'`），再与服务器合并（`mergeServerConversations` / `upgradeConversationId`）。大附件 Markdown、长对话会撞配额，且 PII 落盘；消息权威性在前后端之间来回横跳。
- `configStore`：`/api/config/app` 结果打平成 `getAppConfig('system_name')` 之类字符串键，缺少类型约束。

### 4.6 两种聊天实现并存

1. **`ChatView`（主页聊天）**：POST `/api/.../chat/stream`，`fetch` + `ReadableStream` 手写 SSE 解析；每个会话一个 `AbortController`（可后台并行）；用响应头 `x-chat-subject` 做"临时会话 → 服务端会话 ID"的握手；`onDone` 后重新拉消息覆盖本地。
2. **`ChatWindow` + `chatWsStore`（频道聊天）**：WebSocket `/api/channels/ws`，消息、成员、@、撤回、已读。

即：**同一前端里，"聊天"有两套传输、两套消息模型、两套 UI**，没有共享的消息渲染器（markdown/代码高亮逻辑在 `ChatView` 内又写了一遍）。

### 4.7 BlockEditor / Playbook（最值得学习的部分）

- 基于 tiptap 的"文档即应用"：正文是富文本文档，节点块可执行——`agentTask`（调 Agent）、`dataTable`、`chart`（ECharts）、`inputForm`、`scheduler`、`knowledgeBase`。
- 配套：斜杠命令、块菜单、气泡菜单、自动保存（防抖 + token 防并发）、运行状态轮询、右侧运行输出面板、可折叠聊天侧栏。
- 这是 web-mega 相对 actforce 的**真正产品创新**：把 Agent 的能力从"对话流"提升为"可编辑、可复用、可运行的文档"。
- 代价：tiptap 2.x 全家桶（28 个包）+ ProseMirror 版本 override，单块组件 500~1000 行，状态管理与 store/轮询强耦合。

### 4.8 设计系统与主题

- `components/ui/*`：12 个 shadcn 风格封装（button/card/dialog/alert-dialog/dropdown/input/popover/scroll-area/select/separator/toast/loading），但**缺少** tabs/badge/table/textarea/switch/tooltip/command 等高频件；页面里 158 处裸 `<button>` 与 444 处 `<Button>` 并存。
- 主题：`index.css` 399 行，4 套主题 × 亮暗，`--primary` 等 HSL 变量；`useTheme` 写 `html[data-theme]` + `.dark`，`SysAdminLayout` 又直接写 `documentElement`，`WorkspaceLayout` 又在容器 div 上写 `data-theme` —— **三个写入点、三种持久化键**（`theme` / `personal-theme` / `workspace-theme:<id>`），没有暗色切换入口（`ThemeToggle.jsx` 是死代码）。
- i18n：`i18next` + HTTP backend 读 `/locales/{{lng}}/translation.json`；实际只有 227 个 key，`t()` 调用 378 处，已用 key 中 112 个缺失；中文硬编码字面量 993 条、JSX 中文文本 743 条。**i18n 是半成品，且中英混排**。
- 遗留样式：`App.css` 还留着 Vite 模板的 logo 动画；`index.css` 有 `--rqb-*`、`.compact_navbar` 等其它项目残留。

### 4.9 工程债清单（带证据）

| 问题 | 证据 |
|---|---|
| 死代码 | 14 个组件 0 引用：`ThemeToggle/RichTextEditor/MarkdownReport/VisionTextarea/GroupUserSelector/WorkspaceSwitcherDropdown/ChannelToolbar/ColorPicker12/ExcludedItemsBar/SummaryStats/UsageStatsDetail/DatasetFileUpload/DateRangeDropdown/MultiFileUploader` |
| 个人/工作区成对复制 | `WorkspaceDatasetHome` vs `PersonalDatasetHome` 差异 211 行（大量重复）；两个 knowledge 页面差异 391 行；`SmartDiskFileManager` vs `SmartDiskFiles` 差异 1102 行 |
| 原生弹窗 | `window.confirm` 12 处、`alert` 23 处（如 `WorkspaceApps.jsx:54`、`WorkspaceChannels.jsx:116`）；文档 `agentforce/docs/web/dialog.md` 描述的 `useDialog` 已不存在，改为各组件自写 AlertDialog 状态 |
| 巨型文件 | `WorkspaceSettings.jsx` 1,652 行；`WorkspaceDatasetHome.jsx` 877；`PersonalDatasetHome.jsx` 854；`ChatWindow.jsx` 821 |
| 无效文档 | `RouteProvider` 空实现、`DynamicRoutes` 静态表、`getComponentByName` 未定义 |
| 主题/语言三处写 | 见 4.8 |
| 混用请求层 | 38 `fetch` vs 155 `request` |
| 调试残留 | 69 处 `console.*` |
| 依赖冗余 | `prop-types` 声明但 0 使用；`katex`、`shiki`、`react-remark`、`react-resizable-panels` 等存在重叠能力 |

---

## 5. actforce/web 解剖

### 5.1 启动与壳

- `main.jsx`：`polyfills` → `App` → `index.css` + `@actforce/chat-ui/markdown.css`。
- `App.jsx`（281 行）职责过多：配置/授权加载、登录弹窗、视图切换（chat/files）、线程管理、健康检查 Provider、错误/阻断/未登录三种守卫页、header、侧栏、Toast。
- **没有路由**：文件管理是 `activeView === 'files'` 整页替换；管理后台是 `UserMenu` 里的 `AdminDialog`（80vh 弹窗）。
- Provider：`AppConfigProvider` → `AuthProvider` → `EntitlementsProvider` → `InferenceHealthContext`。
- 守卫顺序：配置失败 → 未登录且禁匿名 → 授权阻断（可被 super 的 `accessFallback` 覆盖）→ 正文。

### 5.2 聊天内核（actforce 的强项）

```text
ThreadSidebar（对话列表，可折叠、重命名、删除、运行小圆点）
  └─ ChatThread(threadId)
       ├─ useThreadStore(threadId)  ← 单一 zustand store，按 thread 分片
       ├─ @actforce/chat-ui 原语（Thread/Message/Composer/ActionBar/Markdown）
       ├─ StepStatusContainer       ← 步骤状态（progress/success/error…）
       ├─ QueueStatus                ← 排队位次
       ├─ MessageAttachments         ← 图片/PDF/Excel/Docx/CSV/文本/AuPage 预览
       ├─ Composer（附件、预览、填入上下文）
       └─ InferenceHealth banner     ← App 级单次轮询
```

- 传输：**共享 WebSocket** `/api/chat/ws?identity_id=...`，按 `conversation_id` 多路复用；事件 `start/token/step_status/attachments/queued/processing/done/snapshot/error`。
- 断线重连后对运行中的 thread 发 `sync` 拿 `snapshot`，带 `streaming_message_id`、`step_statuses`、`is_queued`、`attachments` —— 这是比 web-mega 的 SSE 更完整的"可恢复流"。
- 流式 token 有 1s 合批（`pendingContent` + `flushTimers`），`done` 后用后端权威内容回填并 `reloadFromBackend`，标题通过 `window` 自定义事件回传侧栏。
- 消息模型：assistant-ui 风格的 `{ role, content: [{type:'text', text}], id, metadata.custom.attachments }`；`useExternalStoreRuntime` 桥接。
- 附件：`/api/chat/upload`（30MB 限制），`/api/chat/files/{path}` 读取；`metadata.custom.attachments` 随 `attachments` 事件增量追加。
- 死代码：`AgentSelector`（后端支持会话级 QuickPI/AgentCore 切换，但 UI 未接线）、`FilePreviewList`、`RichTextEditor`、`FileBrowserDialog`（仅注释提及）。
- 风险点：`Thread.jsx` 1,363 行，附件预览逻辑在 `MessageAttachments` 与 `Composer` 里各写一份；`max-w-[--thread-max-width]` 依赖内联变量（`--thread-max-width` 未在 Tailwind 配置里声明）；错误处理以 `console.error` + toast 为主，无错误边界；`done` 事件后动态 `import('./api')` 刷新标题，属于隐式耦合。

### 5.3 文件管理

- `FileManagerPage`（499 行）懒加载，整页替换聊天；内部用 `@actforce/file-manager` 的 `FileBrowser/FileUploader/FilePreview/...`。
- `file-manager` 是独立"子应用"：自带 shadcn 15 件套、`useFileService`、`fileStore`（zustand）、`ToastProvider`、`DialogProvider`、`i18n`（react-i18next，自动探测语言）、上传器（分片/重试/ZIP）。
- 与宿主的设计 token 相同（hsl 变量），但**字体、圆角、密度、i18n、toast 均独立**；宿主的中文界面里可能出现英文文件管理文案。

### 5.4 管理后台

- `AdminDialog`：左侧 tab（用户/快捷提示/技能/系统设置/系统状态）+ `extraTabs`（super 注入许可证）。每个 tab 是一个几百行的自管理组件，直接 `fetch` + 手写 loading/error。
- 没有 URL、没有权限路由、没有统一表单校验；关闭弹窗即丢失状态。

### 5.5 设计系统与主题

- `index.css`：shadcn 变量（橙色 primary `15 72.6% 54.1%`）、sidebar 变量、chart 变量、阴影、字体（Outfit/Merriweather/Fira Code）、`.dark` 变量块；`tailwind.config.js` 已映射 `sidebar/chart`。
- 实际：**没有暗色切换**（`.dark` 永不加），**Outfit 字体未加载**（无 `@font-face`/Google Fonts 引用，回退系统字体），sidebar 变量基本没用到（侧栏用 `bg-muted`/`bg-card` 之类）。
- 组件层：只有 3 个原语；95 处裸 `<button>` vs 9 处 `<Button>`；大量硬编码颜色（`bg-amber-500`/`bg-gray-800`/`bg-red-50`…）导致主题化困难。
- 响应式仅 19 处断点类；`h-screen w-full` 桌面优先；移动端/窄屏基本未设计。
- 无 i18n（全中文），但 file-manager 与 chat-ui 各自带 i18n/markdown 样式，边界不清。

### 5.6 与 super 的契约（重构红线）

`actforce_super/web/src/main.jsx` 依赖：

- `import { App } from '@actforce/web'` + `'actforce-web/index.css'`
- `extensions = { entitlementsFailOpen, adminTabs, banners, accessFallback }`
- super 的 `tailwind.config.js` 从 `node_modules/actforce-web/tailwind.config.js` 继承，并扫描 `actforce-web/src`、`chat-ui`、`file-manager` 的源码路径。
- `src/index.js` 导出：`App / AccessGate / ConfirmDialog / ToastContainer,toast / AuthProvider,useAuth / EntitlementsProvider,useEntitlements / getAuthHeaders,handleApiResponse,md5`。

结论：重构只能**增量化**（保留默认导出与这些命名导出、保留 `extensions` 形状、保留 `index.css` 与 tailwind 可被扫描），或者同步改 super 并接受发布联动。

---

## 6. 异同矩阵

### 6.1 产品与范围

| 维度 | actforce/web | web-mega |
|---|---|---|
| 用户模型 | 单用户 + 匿名 identity + 可选登录/授权 | 多用户 + 个人/工作区双作用域 + 角色/组 |
| 核心场景 | 对话 → 任务执行 → 文件/报告 | 工作区协作 → 执行手册/数据集/知识库/文件门户 |
| 后端契约 | actforce-core（单用户、SQLite） | actforce-mega（PG、RBAC、多模块） |
| 授权 | `entitlements` + 社区/许可证状态 | workspace license + 功能开关 + license 到期 |
| 扩展方式 | 包 + `extensions` 注入（super） | 单体应用，配置开关（dev_features_enabled） |

### 6.2 布局与导航

| 维度 | actforce/web | web-mega |
|---|---|---|
| 壳 | 左侧对话栏 + 顶部 header + 聊天 | 40px 顶部导航 + 整页内容（每页自带子布局） |
| 导航状态 | `useState`（chat/files） | URL 路由（可深链/刷新/后退） |
| 管理入口 | 用户菜单 → 80vh 弹窗（tab） | `/sysadmin/*` 独立左侧栏布局 |
| 文件 | 整页替换聊天，返回按钮 | 独立页面 + 面包屑 + URL `?path=` + 公开分享页 |
| 空态/错误态 | 手写在 App 内（配置失败/未登录/阻断） | 各页面自写 + `LoadingSpinner/LoadingWithText` |
| 响应式 | 19 处断点 | 96 处断点，但顶栏 Tab 仍会溢出 |

### 6.3 聊天实现

| 维度 | actforce/web | web-mega |
|---|---|---|
| 传输 | WebSocket（共享连接、多路复用、snapshot 重放） | POST + ReadableStream（手写 SSE 解析） |
| 会话切换 | 侧栏列表 + 运行指示 | header 内 `Select` + 新建/重命名/删除按钮 |
| 持久化 | 服务端权威；store 内存态 | 服务端 + `localStorage`（`chat-storage`，最近 50 条） |
| 并发 | 每 thread 运行态、排队位次 | 每会话 AbortController，可后台并行 |
| 进度语义 | `step_status` + `queued/processing` + 推理健康 | 仅 token 流 + 空态 loading |
| 附件 | 上传接口 + 类型化预览（Excel/Docx/CSV/AuPage/PDF/图片/文本） | Markdown 内嵌 URL + 简单上传进度 |
| 消息渲染 | chat-ui 原语 + 平滑流式 + 代码高亮 | 自写 `MessageBubble` + shiki + 自定义组件 |
| 产物（报告） | **AuPage 声明式报告渲染 + 导出** | Playbook 文档块（Agent 任务/图表/表格/表单） |
| 频道聊天 | 无 | 另一套 WS + `ChatWindow`（未与 ChatView 共用渲染） |

### 6.4 设计系统与工程

| 维度 | actforce/web | web-mega |
|---|---|---|
| UI 原语 | 3 | 12（+ file-manager 15） |
| 主色/主题 | 橙（1 套） | 4 套 × 亮暗（palace 红/ morning 青/ claude/ astro） |
| 暗色 | 变量有、开关无 | 变量+class 有、入口是死代码 |
| i18n | 无 | 半成品（227 key / 993 中文硬编码 / 112 缺失 key） |
| 请求层 | `lib/api.js` 136 行 + 组件内 53 处 `fetch` | `utils/api.js` 303 行 + 38 处 `fetch` |
| 状态 | 1 个 store（线程域） | 27 个 store（域多、无缓存策略） |
| 代码组织 | 平铺 components/lib | components/pages/stores/hooks/utils（有分层，但重复多） |
| 质量门禁 | 无 lint/test | eslint 有、test 无 |
| 浏览器 | Chrome 68+ legacy | 现代浏览器 |
| 死代码 | 4 个组件 | 14 个组件 + 1 个未定义函数路径 |

### 6.5 相同的问题（两个前端通病）

1. **手写 UI**：大量裸 `<button>`/内联样式/重复弹窗，缺少 Tabs/Table/Tooltip/Command 等基础件。
2. **巨型组件**：1,300~1,650 行文件，逻辑/视图/store 三合一。
3. **无类型**：全靠运行时；接口字段（`errno/errmsg/detail`、`metadata.custom.attachments`、`subject`）靠约定。
4. **无自动化测试**：聊天流、上传、鉴权等关键链路零覆盖。
5. **错误与空态不统一**：`console.error`/`alert`/`confirm`/toast/自绘页面五种方式并存。
6. **中文硬编码**：即使有 i18n 也未真正落地。
7. **过度依赖 `window` 自定义事件**：`thread-title-updated`、`recent-tasks-updated`、`workspace-theme-changed` 做跨层通信。
8. **文档与代码漂移**：`docs/web/dialog.md` 描述的组件已不存在。

---

## 7. 借鉴 / 不借鉴清单

### 值得借鉴（web-mega）

- **URL 驱动的 IA**：一级导航 + 列表/详情路由 + 返回路径；刷新/分享/深链天然可用。
- **顶部一级导航 + 页面内二级布局**的壳层抽象（对 actforce 可简化为左侧轨道 + 主区，不必照搬 40px 顶栏）。
- **设计 token 驱动主题**（HSL 变量 + `data-theme`），但要收敛为"单一写入点"。
- **功能域目录化**：`pages/` + `stores/` + `components/<域>/`；对 actforce 只需 6~8 个域。
- **执行手册的"文档即应用"思想**：可作为 actforce `AuPage` 的长期演进方向（报告不仅能看，还能参数化/重跑）。
- **公开分享页**（`/p/:slug`）与 **URL 可寻址的文件路径**。
- **统一的 `request` 错误对象**（`errno/errmsg/detail`）与 401 兜底。

### 不要借鉴（反模式）

- 个人/工作区**成对复制页面与 store**（应做 scope 参数化）。
- **聊天消息持久化到 localStorage** 再与服务端合并。
- 三处写主题 + 三套持久化键 + 4 套主题硬编码。
- 巨型 settings 页面（1,652 行）/ 巨型 dataset 页面（877 行）。
- `window.confirm/alert`、各组件自写确认弹窗。
- 每个页面自管 fetch/loading/error，无共享 query 层。
- 半成品 i18n 与中英混排。
- 死代码与未定义引用（`getComponentByName`）。
- 依赖堆叠（tiptap 28 包 + 3 个编辑器 + 2 个表格 + 2 个高亮）而无 bundle 预算。

---

## 8. 重新设计方案（建议）

### 8.1 产品定位与设计原则

**定位**：单用户、聊天优先、文件与报告为产物的"Agent 工作台"，同时作为 super 的内核壳。

原则：

1. **Chat-first, artifact-second**：聊天是主路径；文件/报告是可持续访问的产物，不再"切页丢失上下文"。
2. **URL 即状态**：任何可返回的位置都有路由；弹窗只用于确认/短表单。
3. **一个设计系统**：宿主、chat-ui、file-manager 共用同一 token 与同一套原语；删除并行实现。
4. **服务端权威**：消息、会话、运行态以服务端为准；本地只做乐观 UI 与草稿。
5. **默认中文、可选英文**：i18n 只做"有需求的语言"，key 必须有类型/校验，不再半成品。
6. **可扩展但不侵入**：feature 目录 + 注册表；super 只注入页面/横幅/守卫，不改壳。

### 8.2 目标 IA 与路由

```text
/                          → 重定向 /chat
/login                     → 登录页（独立壳）
/chat                      → 空态（欢迎 + 快捷提示）
/chat/:threadId            → 对话
/files                     → 文件根目录
/files/*path               → 目录/文件（预览面板）
/reports/:id               → AuPage 报告（全屏阅读/导出）
/skills                     → 技能（若开放给普通用户）
/prompts                    → 快捷提示（管理员）
/settings/profile           → 个人设置
/settings/system            → 系统设置（管理员）
/settings/users             → 用户管理（管理员）
/settings/status            → 运行状态（管理员）
/admin/license              → super 注入
```

布局：

```text
┌──────────────────────────────────────────────────────────────┐
│ TopBar：Logo/产品名 · 面包屑/标题 · 搜索 · 健康状态 · 用户菜单   │
├──────┬───────────────────────────┬───────────────────────────┤
│ 轨道 │ 主区（列表/聊天/页面）      │ 产物面板（可选，可折叠）     │
│ 48px │ 对话列表 | 聊天时间线       │ AuPage/文件预览/运行输出     │
│ 图标 │                           │                           │
└──────┴───────────────────────────┴───────────────────────────┘
```

- **左侧轨道**（图标 + tooltip）：聊天、文件、报告、设置；替代当前 header 上的"文件管理"按钮与用户菜单里的管理入口。
- **中栏**：桌面端 = 对话列表（可折叠）+ 聊天；窄屏 = 抽屉。
- **右栏产物面板**：点击消息中的 AuPage/文件/图表 → 右侧打开，不打断聊天；可全屏到 `/reports/:id` 或 `/files/*path`。
- 移动端：单栏 + 底部 Tab（聊天/文件/我的），对话列表与产物均为全屏抽屉。

### 8.3 分层与包结构

```text
actforce/
├─ packages/
│  ├─ ui/                 ← 新：token + 原语（button/card/dialog/alert-dialog/
│  │                         dropdown/popover/select/tabs/table/tooltip/toast/
│  │                         input/textarea/switch/badge/scroll-area/command）
│  ├─ chat-core/          ← 新：无 UI 的聊天内核
│  │                         transport(ws/sse) / message model / thread store /
│  │                         stream reducer / attachment pipeline
│  ├─ chat-ui/            ← 保留：原语 + Markdown（改依赖 @actforce/ui，去掉自带样式）
│  └─ file-manager/       ← 保留：去掉自带 ui/toast/dialog/i18n，改依赖 @actforce/ui
├─ web/
│  └─ src/
│     ├─ app/             ← main/App/router/providers/guards
│     ├─ shell/           ← AppShell/TopBar/Rail/ArtifactPane/CommandPalette
│     ├─ features/
│     │   ├─ chat/        ← 页面 + Composer + Messages + StepStatus + Queue
│     │   ├─ artifacts/   ← AuPage 渲染/报告列表/导出
│     │   ├─ files/       ← 复用 file-manager，补路由与面板
│     │   ├─ auth/        ← 登录/身份/会话
│     │   ├─ settings/    ← 个人/系统/用户/状态
│     │   └─ admin/       ← 可注入的 admin 页面注册表
│     ├─ api/             ← client + endpoints + 错误规范化（替代组件内 fetch）
│     ├─ i18n/            ← zh-CN + en，key 校验脚本
│     └─ styles/          ← tokens.css（唯一主题写入）、global.css
```

关键决策：

- **新包用 TS**（`ui`、`chat-core`、`api`），宿主 JSX 逐步迁移；不追求一次性 TS 化。
- `chat-core` 不依赖 React（纯 TS + zustand vanilla），`chat-ui` 只做展示，`features/chat` 组装。这样 super/桌面端可复用内核。
- `file-manager` 改为**受控组件库**：不再自带 Provider/i18n/Toast；样式只依赖 `@actforce/ui` 的 token。
- 保留 `actforce-web` 包导出与 `extensions`；新增 `registerAdminSection()`/`routes` 注入点但保持向后兼容。

### 8.4 设计系统（token 优先）

建议 token 分层（CSS 变量，一个写入点 `html[data-theme][data-mode]`）：

```text
基础：--background/--foreground/--card/--popover/--muted/--accent/--border/--input/--ring
语义：--primary/--secondary/--destructive/--success（新增）/--warning（新增）/--info（新增）
结构：--sidebar-*/--rail-*/--chart-1..5/--radius/--shadow-*/--density（新增）
字体：--font-sans/--font-mono（真正加载字体，或明确用系统字体）
```

规则：

- 页面/组件**禁用**调色板类名（`bg-amber-500`）与任意值；只允许语义 token（`bg-warning`）。
- 密度用 `--density` 驱动（compact/comfortable），替代到处写 `h-8/h-9`。
- 主题：先用 1 套 A 珊瑚单强调色 + 暗色；4 套主题是 mega 的产品需求，actforce 不照搬。
- 暗色入口放进用户菜单，持久化键统一为 `theme` + `mode`，由 `useTheme` 单一出口写 `documentElement`。
- 反例参考：web-mega 的 `useTheme`/`SysAdminLayout`/`WorkspaceLayout` 三处写主题必须避免。

### 8.5 聊天内核重构

消息模型（显式、可扩展）：

```ts
type MessagePart =
  | { type: 'text'; text: string }
  | { type: 'image'; url: string; alt?: string }
  | { type: 'file'; name: string; url: string; mime: string; size?: number }
  | { type: 'artifact'; kind: 'aupage' | 'chart' | 'table'; ref: string }
  | { type: 'step'; ... }

type ThreadMessage = {
  id: string; role: 'user' | 'assistant' | 'system';
  parts: MessagePart[]; createdAt: string;
  status?: 'streaming' | 'done' | 'error';
  meta?: { steps?: StepStatus[]; queue?: number; elapsed?: number; attachments?: Attachment[] }
}
```

Store 拆分：

- `transport`：WS 连接/重连/多路复用/快照；暴露事件流。
- `reducer`：把 `start/token/step_status/attachments/queued/processing/done/snapshot/error` 归约为 thread 状态（纯函数，可测）。
- `store`：thread 索引、消息、运行态、草稿（草稿才进 localStorage，按 thread 限长）。
- `selectors`：侧栏/标题/未读/运行中。

体验要求：

- 流式渲染用 `requestAnimationFrame` 合批或 chat-ui 的平滑文本；保留 1s 合批但**不要**在 `done` 后依赖动态 `import()`。
- 消息级操作（复制/重试/删除/填入输入框）统一走 `MessageActions` 接口；附件预览走**一个** `PreviewRegistry`（按 mime/扩展名），删除 `MessageAttachments` 与 `Composer` 的重复预览逻辑。
- 可访问性：`aria-live="polite"` 流式区域、消息列表 `role="log"`、焦点管理与 Esc 关闭；快捷键 `Cmd/Ctrl+Enter` 发送、`/` 打开快捷提示。
- 性能：虚拟化长对话（>200 条）；附件图片懒加载；ECharts/AuPage/Office 预览全部动态 import。

### 8.6 产物（AuPage）与文件

- 把 AuPage 从"消息附件预览"提升为**一等产物**：
  - `/reports` 列表（按会话/时间/类型）；
  - `/reports/:id` 阅读页（目录、打印/导出 PDF/DOCX/HTML）；
  - 聊天右侧 `ArtifactPane` 内嵌，支持"在报告中打开"。
- 文件管理保留 `file-manager` 能力，但改为：
  - `/files/*path` 路由 + 面包屑 + 搜索；
  - 预览复用统一 `PreviewRegistry`（图片/PDF/Office/CSV/音频/文本/AuPage）；
  - 上传面板与聊天附件共用同一个 `uploader`（进度/取消/重试/ZIP）。
- 后端已具备：`/api/disks/default/*`（WebDAV 风格）、`/api/chat/files/*`、`/api/aupage/export`、`/api/markdown/export`、`/api/process`、`/api/search`。

### 8.7 管理后台

- 从 `AdminDialog` 弹窗改为 `/settings/*` 路由 + 统一 `SettingsLayout`（桌面左侧二级导航，窄屏 Tab）。
- 每个面板用 `react-hook-form` 风格的受控表单（或轻量 `useForm` 封装）+ 统一 `api` 层；错误/成功走全局 toast。
- super 的 `adminTabs` 继续支持，但映射为路由项：`extensions.adminSections = [{ id, label, icon, path, component }]`；旧 `adminTabs` 保持兼容。
- 用户/技能/提示/配置的表格统一用 `@actforce/ui` 的 Table + 分页 + 空态 + 确认弹窗（不再 `window.confirm`）。

### 8.8 主题 / i18n / 响应式 / 质量基线

**主题**：A 珊瑚单强调色 + 暗色；token 唯一写入点；`index.css` 只保留 tokens 与 reset；删除 sidebar/chart 未用变量的误导。

**i18n**：建议先 `zh-CN` 单语（把文案抽到 `t()`），英文按需增量；强制 key 校验（脚本扫描 `t('...')` 与 locale 文件，CI 失败）。不要复制 web-mega 的 227 key 半成品。

**响应式**：定义 3 档断点（<768 单栏 / 768–1280 双栏 / >1280 三栏），只在 `shell` 与 `ArtifactPane` 做布局分支，页面内部尽量用 grid 自适应；禁止 `min-w-0` 救火式堆叠（用 `minmax(0,1fr)` 网格）。

**质量**：

- ESLint（react-hooks、import 排序、no-unused、no-console（允许 warn/error））+ Prettier。
- Vitest：`chat-core` reducer/transport、`api` 错误映射、`format`/`preview` 工具。
- Playwright（或手写冒烟脚本）：登录 → 发消息（mock WS）→ 附件预览 → 文件浏览 → 报告导出 → 设置保存。
- 预算：首屏 JS gzip ≤ 250KB；聊天路由 ≤ 400KB；AuPage/ECharts/Office 全部异步；构建保持 Chrome 68 legacy（与 super 一致）。
- 可观测：统一 `logger`（开发 console、生产可选上报），替换 53/69 处裸 `console`。

### 8.9 兼容性红线

1. `@actforce/web` 的导出面（`App`、`AccessGate`、`ConfirmDialog`、`Toast`、Auth/Entitlements Hooks、`getAuthHeaders/handleApiResponse/md5`）保持。
2. `extensions`：`adminTabs / banners / accessFallback / headerActions / entitlementsFailOpen` 全部保留；新增字段可选。
3. `actforce-web/index.css` 可被 super 直接 import；tailwind 配置仍从 `actforce-web/tailwind.config.js` 继承并可扫描到新包（`ui`/`chat-ui`/`file-manager`）源码。
4. 浏览器目标保持 Chrome 68+（`@vitejs/plugin-legacy` + polyfills）；不要引入仅在现代浏览器可用的 API（`structuredClone`、`Array.at` 等需 polyfill 或避免）。
5. 后端 API 不变；新增字段（如 artifact part）需后端兼容或前端派生。

---

## 9. 迁移路线（建议分 5 阶段）

> 原则：每阶段可独立发布；先"加壳不改行为"，再"换内核不改功能"，最后"做视觉与体验"。

| 阶段 | 内容 | 产出/验收 |
|---|---|---|
| **P0 基线（1 周）** | 冻结新的一次性 UI；加 ESLint/Prettier/Vitest；统计并清理死代码（AgentSelector/FilePreviewList/RichTextEditor/FileBrowserDialog）；建立 token 草案与 bundle 预算 | lint/test 可跑；死代码删除；构建体积基线记录 |
| **P1 壳层（1–2 周）** | 引入 `react-router-dom`；`AppShell + TopBar + Rail + 路由表`；把"chat/files"改为 `/chat`、`/files/*`；`AdminDialog` 平移为 `/settings/*`（先保留弹窗作为兜底）；保留 `extensions` 注入 | 深链/刷新/后退可用；super 构建通过；功能无回归 |
| **P2 UI 包（2 周）** | 抽 `@actforce/ui`（token + 14 个原语 + toast/dialog/confirm 服务）；chat-ui/file-manager 改用共享原语；删除 file-manager 自带 ui/toast/dialog/i18n | 3 处设计系统收敛为 1；`window.confirm/alert` 清零；暗色开关可用 |
| **P3 聊天内核（2–3 周）** | 抽 `@actforce/chat-core`（transport/reducer/store/selectors）；消息 part 化；统一 `PreviewRegistry`；接入 `ArtifactPane`；补 reducer/transport 单测 | 消息/步骤/排队/快照行为等价；`Thread.jsx` < 400 行；长对话虚拟化 |
| **P4 产物与体验（2–3 周）** | `/reports` + `/reports/:id` + AuPage 阅读/导出；文件路由化 + 预览统一；移动端 3 档布局；i18n 抽取（zh-CN）；a11y/快捷键 | 报告可从聊天/列表双入口打开；窄屏可用；t() 覆盖主流程 |

每阶段结束跑：`pnpm build`（含 legacy）、super 仓库 `pnpm build`、冒烟脚本。

**不建议**在 P1 之前重写 `Thread.jsx` 或引入 tiptap/BlockEditor：先把壳和 UI 基线做好，聊天行为保持等价，避免"重构 + 功能变更"叠加风险。

---

## 10. 风险与待决策

| 风险 | 影响 | 缓解 |
|---|---|---|
| super 依赖 `actforce-web` 包与 tailwind 扫描路径 | 破坏即发布联动 | 先写兼容测试（super 构建）；导出面加 deprecation 而非删除 |
| Chrome 68 legacy | 新依赖可能不兼容 | 每个新包检查 `build.target`/polyfill；避免现代语法；CI 跑 legacy 构建 |
| 聊天内核重写引入行为回归 | 核心体验 | reducer 纯函数 + 录制事件回放测试；灰度（保留旧路径开关） |
| 产物面板与路由化改变用户习惯 | 学习成本 | 首版保留"文件整页"入口；面板可关闭；提供快捷键说明 |
| i18n 抽取量大 | 工期 | 只抽主流程（导航/聊天/文件/设置/错误），管理后台后置 |
| 设计系统与 file-manager 的历史样式冲突 | 视觉不一致 | 先统一 token，再逐组件替换；禁止新增调色板类名（lint 规则） |
| 无后端契约文档 | 前后端联调 | 在 `web/src/api` 中集中定义 endpoint + zod/手写校验；与 Rust handler 对照生成清单 |

**需要产品/技术确认的 5 个问题**：

1. actforce 是否计划承接 mega 的部分能力（工作区、执行手册、数据集）？若否，路由与导航只做 4 个域。
2. 是否必须支持英文？若只中文，i18n 是否直接不做（减少一层复杂度）？
3. 暗色模式是否在当前版本交付？主题数量是否保持 1 套？
4. 聊天是否需要"后台多会话并行 + 全局任务中心"（web-mega 有），还是保持单会话聚焦？
5. 是否允许把 `chat-core` 提升为独立包供桌面端（`desktop/`）复用？

---

## 附录 A：关键文件索引

| 主题 | actforce | web-mega |
|---|---|---|
| 入口 | `web/src/main.jsx`、`web/src/App.jsx` | `src/main.jsx`、`src/App.jsx` |
| 壳/布局 | `App.jsx` header + `ThreadSidebar` | `pages/WorkspaceHome.jsx`、`pages/PersonalHome.jsx`、`components/SysAdminLayout.jsx` |
| 路由 | 无 | `App.jsx` + `components/DynamicRoutes.jsx` |
| 聊天 | `components/Thread.jsx`、`lib/threadStore.js`、`lib/api.js` | `components/ChatView/*`、`hooks/useChatStream.js`、`stores/chatStore.js`、`components/ChatWindow.jsx`、`stores/chatWsStore.js` |
| 文件 | `components/FileManagerPage.jsx`、`packages/file-manager/*` | `components/SmartDisk/*`、`pages/WorkspaceSmartDiskHome.jsx` |
| 产物/文档 | `components/AuPageRenderer.jsx`、`docs/aupage_design.md` | `components/BlockEditor/*`、`components/Playbook/*` |
| 管理 | `components/AdminDialog.jsx` + 5 个面板 | `pages/SysAdmin*.jsx`、`pages/WorkspaceSettings.jsx` |
| 设计 token | `web/src/index.css`、`tailwind.config.js` | `src/index.css`、`tailwind.config.js` |
| 扩展契约 | `web/src/index.js`、`actforce_super/web/src/main.jsx` | — |
| 文档 | `README.md`、`docs/*` | `README.md` 仍是 Vite 模板、`agentforce/docs/web/dialog.md`（已过期） |

## 附录 B：本次未覆盖

- 运行时视觉走查（需启动后端 + 浏览器），建议补 5 张关键截图（登录/聊天/文件/报告/设置）作为重构前后对照。
- 真实接口联调与性能采样（首屏、流式延迟、长列表滚动）。
- `desktop/`（Electron）与移动端外壳的复用方式。
- 无障碍与国际化合规（WCAG 2.1 AA）细化清单。
