# 现有代码影响盘点（Phase 0）

盘点范围：ActForce 现有 AI chat / 会话数据 / 项目 / 文件上传 / 流总线 / 前端引用 / 测试。每条给出
精确路径、关键行/函数与处理动作（对应 tasks.md 阶段任务编号）。频道/客服/连接器内部实现不在改造范围，
但共享的认证中间件与流总线边界必须明确。

## 1. 路由、状态与认证中间件

### `crates/actforce-core/src/app.rs`（1023 行）
- `app.rs:23` 引入 `chat::{chat_router, ChatState}`；`app.rs:30` 引入 `QuickPiManager`；
  `app.rs:259-276` 创建 `QuickPiManager`/`ChatState`；需改为创建新 `SessionRuntime` 注册表、
  `SessionIndex`、`CheckpointManager`、`Artifact` 缓存、`StreamHub`、`AgentCore` adapter 与新
  `AppChatState`（任务 0.1/1.4/3.x/4.x）。
- `app.rs:355-474` 两个分支（有无静态目录）各有一份路由表，**两份都要改**（任务 2.8-2.15）：
  - 删除 `app.rs:364-367` 与 `426-429` 的 `/api/chat`、`/api/chat/` nest；
  - 新增 `/api/sessions/*`（list/detail/rename/delete/entries/context/artifacts/checkpoints/files）、
    `/api/agent/*`（new/running/{id}/command）、`/stream`、`/api/fs/file`、`/api/fs/browse` 保持；
  - `/api/projects` 保持路径但 state 去 identity；
  - 旧 `chat_state` 的 `desktop_beats` 仍需供 `/api/desktop/*`（`app.rs:369-378`, `431-440`），
    改为新 AppState 中 beats 或独立 `DesktopState`；`desktop.rs:22,84,107,131` 当前依赖
    `ChatState.quickpi.running_ids()`，需改为新 runtime `running_ids()`。
- 认证中间件：
  - `app.rs:642-694 auth_guard`：对所有 `/api/*` 强制 JWT（仅少量公开路径）。单用户 chat 新路由
    **必须加入公开 allowlist**（或拆出无条件放行的子 Router 且不被外层 `auth_guard` 覆盖）：
    `/api/sessions`, `/api/agent`, `/api/projects`, `/api/fs`, `/api/disks`, `/api/llm/catalog`
    及模型只读列表、`/stream`。注意 `app.rs:480-486` 的 layer 顺序，`auth_guard` 最后覆盖全部路由，
    必须在 `auth_guard` 的 `is_public` 中增加这些前缀（`/stream` 非 `/api/` 已天然公开），并保证
    `X-Identity-Id` 不再被这些 handler 读取。
  - `app.rs:696-744 entitlement_guard`：非 identity，可保持对频道/管理接口；若产品要求本地免许可
    拦截 chat，需将新 chat 路由加入其 `is_public`；否则不改（评审决策：默认仅绕过 auth_guard）。
  - `auth.rs:407-... admin_middleware` 仅挂 `/api/skills`（`app.rs:409,471`），不动。
  - `/api/channels/*`、`/api/threads/*`、`/api/support/*`、`/api/connectors/*` 保持现有
    identity/JWT 与 `channels/routes.rs:106-117 resolve_identity`（`X-Identity-Id`）逻辑，不在本
    变更改造；新单用户路由不得复用 `resolve_identity`。
- `app.rs:950-1022` 测试 helper 保持频道/license 测试；新增单用户路由集成测试验证无 JWT/无
  identity 可访问 session/project/fs/stream，且旧 `/api/chat/*` 返回 404（任务 1.4/2.15）。

### `crates/actforce-core/src/desktop.rs`
- `desktop.rs:22` `use crate::chat::ChatState`；`84 beat`, `107`、`131 running` 依赖
  `ChatState { db_pool, quickpi, desktop_beats }`。改为新 `DesktopState { beats, runtime_registry }`
  或保留 `ChatState` 兼容结构但移除旧 chat 字段/路由，避免编译耦合（任务 3.12/10.1）。

## 2. 旧 chat 实现与数据库清理

### `crates/actforce-core/src/chat.rs`（1859 行）— 大幅删除/重写
- `chat.rs:117-157`：`ChatState`、`chat_root_trailing_router`、`chat_router`（旧 `/`, `/ws`,
  `/upload`, `/conversations*`, `/files/*`）— 删除旧路由（任务 2.15），仅按新多层模块拆分保留
  必要时薄 re-export。
- 身份/多路复用辅助：`159-213 extract_identity_id/resolve_identity_ids`、`430-535 websocket/handle_ws`、
  `537-859 handle_ws_send/sync`、`860-944 conversation_agent_backend/enrich_conversation_response/
  conversation_is_running` — 删除；新流程无 identity 复用。
- 旧事件转换/队列/LLM 直连：`945-1228 run_quickpi_send/run_quickpi_sync/build_quickpi_message/
  call_llm` — 删除；`1229-1319 call_llm` 若仅旧 `/api/chat` 使用则删除（保留 `llm.rs` 的模型测试/
  ResolveModel 能力）。
- 旧 REST handlers：`1320-1661 list_conversations/create_conversation_handler/get_messages_handler/
  get_conversation_running_handler/update_conversation_handler/delete_conversation_handler` — 删除。
- 上传/文件：`1662-1859 multipart_error/upload_file/serve_chat_file` — 迁移到新
  `routes/files.rs`（路径 `/api/sessions/{id}/files` 与 `/api/fs/file`），删除旧 `/api/chat/*` URL
  （任务 2.13/2.15）；`chat.rs` 文末 `mod tests` 中依赖旧 chat API 的用例随之删除/替换。
- `crates/actforce-core/src/quickpi_runtime.rs` 全文件（264 行：`QuickPiSession/QuickPiManager/
  get_or_create/to_chat_event` 及 hydrate）— 删除；`lib.rs:42` 不再导出；由
  `agent_runtime::{SessionRuntime,AgentRegistry}` 替代（任务 3.12）。`crates/quickpi/src/runtime.rs`
  旧 `HistoryMessage`/`hydrate`/`QuickPiEvent` 桥（1-560 行）删除或仅测试辅助（任务 3.12）。

### `crates/actforce-core/src/database.rs`（507 行）
删除/重写以下函数（任务 2.10/2.15/8.7）：
- `72-100 create_conversation / create_conversation_with_model`；`105-141
  create_conversation_with_model_and_cwd`（写 conversations 表）；
- `144-159 set_conversation_cwd_and_project`；
- `162-204 get_conversation_llm_model / set_conversation_llm_model`（改由会话 entry 读取，无需 DB）；
- `209-237 get_conversation_agent_backend / set_conversation_agent_backend`（改 `actforce:backend`
  entry）；
- `242-295 get_identity_ids_for_user / get_conversations_by_identity`（旧会话列表/身份，删除）；
- `313-381 create_message / create_message_with_id / get_messages_by_conversation`（删除）；
- `383-400 update_conversation_title`、`402-434 get_conversation_by_id_any / get_conversation_by_id`、
  `435-467 auto_name_conversation_if_empty`（删除/改为 sessions title helper）；
- `default_llm_model_id`（190-203）可保留给新 `/api/agent/new` 解析默认模型；`get_setting_i64`
  （298-311）保留。
- `mod tests` `486-507 conversations_persist_their_agent_backend` 删除（旧表不存在）。

### `crates/actforce-core/src/models.rs`（334 行）
- `35-61 Message / Conversation` 结构删除；`118-216 MessageResponse / ConversationCreate /
  ConversationResponse` 删除或替换为新 DTO；`220-263 AttachmentInfo/UploadedFileInfo/ChatRequest`
  保留上传所需字段并调整（`UploadedFileInfo` 等按旧 `chat.rs::upload_file` 实际使用为重命名兼容，
  新响应按 contracts §3.13）；`User/Skill/SystemSetting/QuickPrompt` 保留。
- 其他文件引用 `models::Conversation/Message` 的位置用 `rg` 清理（`chat.rs`, `database.rs`,
  `projects.rs`）。

### `crates/actforce-core/migrations/`
- 最新为 `0014_merge_projects_by_user`；新增 `0015_single_user_chat.up.sql` / `.down.sql`
  （任务 2.10）：
  - `DROP TABLE IF EXISTS messages;`（含索引 `ix_messages_*` 自动/显式 drop）；
  - `DROP TABLE IF EXISTS conversations;`（含 `ix_conversations_*`、`ux_...`）；
  - 重建 `projects` 去 `owner_identity_id`：`(id PK, name, root_dir UNIQUE, is_default CHECK, created_at, updated_at)`
    + 全局部分唯一索引 `ux_projects_default ON projects(is_default) WHERE is_default=1`；SQLite 需
    `PRAGMA foreign_keys=OFF` 表重建（参考 0014 写法，注意 0012/0013 的 conversation FK 已随表删除）；
  - 其他表（users/user_identities/channels/threads/channel_messages/channel_events/channel_reads/
    connectors/outbox/llm_*/skills/system_settings/quick_prompts 等）**不要改**；
  - down 迁移重建旧表结构（可不回填数据，保持 up/down/up 可运行）；测试 `app.rs` 的迁移内存库
    需通过。

## 3. 项目 / 文件 / 模型接口影响

### `crates/actforce-core/src/projects.rs`（1304 行）
- 去 identity：删除 `channels/routes::resolve_identity` import/调用与所有 `owner_identity_id`：
  `23-57 Project/ProjectRow`、`235-295 project_owner_key/get_owned_project/
  get_owned_project_by_root`、`296-354 resolve_or_create_project_for_cwd`、`356-402
  resolve_conversation_directory`（不再读 conversations.project_id）、`404-488
  get_default_project/ensure_default_project`、`490-519 conversation_workspace`（改按会话
  header.cwd，应移到 sessions 模块）、`520-666 list/create/update/delete_for_owner`、
  `672-738` handlers 去掉 `HeaderMap` 与 identity 参数（任务 2.11）。
- SQL 改全局唯一 `root_dir`；默认项目单例；错误映射为 contracts §3.11/错误码（`project_conflict`、
  `project_not_found`、不可删默认）。
- 测试 `746-1304`：`linked_identities_share_projects_and_default_directory`、
  `chat_api_creates_from_cwd_and_returns_resolved_project` 等依赖 identity/旧 chat 的用例删除或改
  单用户 CRUD/`/api/agent/new` cwd 绑定测试（任务 2.14）。

### `crates/actforce-core/src/fs_browse.rs`（322 行）
- `25-27 router` 已有 `/browse` GET/POST 且无 identity；因全局 `auth_guard` 仍拦截，需按 §1 放行；
  新增 `GET /api/fs/file`（路径规范化 + allowed roots + 防穿越）可放本文件或 `routes/files.rs`
  （任务 2.12）。`86-144 browse`、`146-183 create_directory` 保持响应形状。
- `disks.rs`（`/api/disks/default*`）同样无 handler 级 identity 但受 `auth_guard` 保护；单用户化后
  需放行 auth_guard（任务 2.12）；`file_ops.rs` 的 `/api/process`、`/api/search` 无 identity，按需
  放行/保留。
- `attachment_handler.rs`（140 行）`save_single_attachment_from_base64/save_attachments` 仅内部
  base64 附件路径，检查其输出目录是否仍符合 `<files/chat>/<id>`；否则改走新上传 helper。
- `config.rs:127-134` 已把 `chat_attachments_dir/chat_files_dir = <data_root>/files/chat`，与
  contracts 一致，无需改路径，仅补 `<data_root>/cache` 目录与 fodelta 发现配置；`config.rs:10-52
  AgentBackend` 可移至新 runtime backend 类型，保持 `quickpi` 默认、`agentcore` 兼容。

### `crates/actforce-core/src/llm.rs`（2158 行）
- 模型选择前端走后端 `/api/llm/catalog`（`llm.rs:1447-1463 router`，`1570 catalog_handler`）；
  当前 `require_user/require_admin`（`46-73`）会在无 JWT 时 401。单用户 chat 无需 identity/JWT：
  需将 `catalog`、只读 `providers/models`（聊天页模型选择所需）改为无 auth 或加入 auth_guard
  放行+handler 去 `require_user`；管理写操作可保留既有 admin 鉴权（任务 2.11/5.10 契约支撑）。
- 运行时模型解析复用 `llm.rs:1064-1318 ResolvedModel/ResolvedSelection/resolve_model`，新
  `agent_runtime/provider` 适配调用它（任务 3.2）；`llm.rs` 的模型触发测试用
  `test_provider_handler`/`test_model_handler` 不动。

## 4. 流总线边界（channels vs agent/session）

现有 `web/src/lib/stream/` 是**频道专用协议**，新 `/stream` 是 Pi Star 通用 channel 协议，二者协议
不兼容（旧 channels：`hello{identity_id,since}` / `subscribe{channel_ids,thread_ids}` / `event{seq}` /
`sync.required`；新：`sub{id,channel,cursor}` / `ev{channel,seq,data}` / `gap` / `sub_ok`）。
决策：保持 channels 总线不动，新增独立 agent stream 总线（共享同一套 SharedWorker/leader/direct
架构代码可抽取 generic relay，但协议/URL 必须分开）。

### 服务端边界
- `crates/actforce-core/src/channels/ws.rs`（700+ 行：`upgrade/handle/writer_loop/push_json/
  push_sync_required/Subscription`）与 `channels/hub.rs`（`ChannelHub` broadcast）仅服务
  `/api/channels/ws` 和 `channel_events` SQLite seq；**不需要改协议**，也不要把 agent 事件塞进
  ChannelHub（其 seq 是 SQLite 全局/频道持久 seq，语义不同）。
- 新增 `crates/actforce-core/src/stream/{mod.rs,hub.rs,sources.rs,ws.rs}` 对应 `/stream`，独立内存
  环形缓冲/Channel seq/holder 限流（移植 Pi Star stream；任务 4.1-4.4）。路由挂在 `app.rs` 顶层
  `/stream`，不经过 channels state，也不需要 identity。
- 频道前端总线 `web/src/lib/stream/{bus.js,relay.js,worker.js}`：
  - `bus.js:25-38` 全局 `identityId/since/status/seq`；`168-174` hello；`206-215 connectChannels`；
  - `relay.js:41-47` identity 状态；`176-190` hello；`293-320 webSocketTransport` 硬编码
    `/api/channels/ws?identity_id=...`；
  - `worker.js:1-44` SharedWorker 固定加载 relay。
  这些文件被 `web/src/lib/channels/useChannels.js` 依赖（频道子系统）；**不要改其协议破坏频道**。
  方案：新增 `web/src/lib/agent/stream-bus.js` + `agent/stream-worker.js`（或把 `relay.js` 参数化为
  可传 URL handler/协议适配，默认仍走 channels），实现 `sub/channel/cursor/gap/event/resync`；
  `web/src/lib/agent/connection.js` 消费它订阅 `agent:<id>` 与 `sessions:status`（任务 4.5/4.7）。
  SharedWorker/leader/direct 三路径都需测试（现有仅 `web/src/lib/directory-picker.test.mjs`，需补
  node 逻辑测试，任务 4.5/5.x）。

## 5. 前端旧 chat API / 状态 / 组件引用

### 数据层
- `web/src/lib/api.js`（205 行）：全部旧 `/api/chat` 封装（`getConversations/createConversation/
  getThreadMessages/sendMessage/saveThreadMessagesForThread/deleteThreadMessages/
  updateConversationTitle/updateConversationModel/updateConversationCwd`）依赖
  `getStoredIdentity()` 与 `getAuthHeaders()`；重写/拆到新 `web/src/lib/agent/api.js`（或新
  `sessions.js`），移除 identity 参数与 `API_BASE_URL='/api/chat'`；`getInferenceHealth` 可保留。
- `web/src/lib/aiThreads.js`（99 行）：`1-5` 依赖 threadStore 共享 WS；`27-98 useThreads(identityId)`
  用 `getConversations/createConversation/deleteThreadMessages`，`project_id/project_name` 映射
  `7-21`，`running` 触发 `openSharedWS/sync` `38-52`。重写为 `/api/sessions?details=1` +
  `sessions:status` 订阅 + 项目由 `cwd` 匹配 `projects.root_dir`，新建会话草稿态（任务 5.6/5.9/5.10）。
- `web/src/lib/threadStore.js`（737 行）：旧 SharedWS 28-128、事件消费 136-260（`init/user_message/
  token/step_status/attachments/queued/processing/done/error/snapshot`）、上传 315-351（`/api/chat/upload`）、
  `reloadFromBackend` 390-430、`sendMessage` 537-645（`openSharedWS/awaitSharedWSOpen/sendSharedWS/
  createConversation/projectId`）、`initThread` 658-737（`/api/chat/conversations/{id}/running` + sync）。
  整体替换为 `web/src/lib/agent/{session-state,streaming-message,types,wire,artifacts,connection}.js`；
  删 1s flush timer（172-188）、snapshot 文本拼接、`done` reload。
- `web/src/lib/projects.js`（78 行）：`useProjects(identityId)`（50-76）在无 identity 时返回空；
  改为无参 `useProjects()` 调用 `/api/projects`（去 `getStoredIdentity` 判断，保留错误读取
  `data.code/message`）。
- `web/src/lib/llm.js`（97 行）：`request` 带 `getAuthHeaders()`；chat 模型选择可保留 header 但
  `/api/llm/catalog` 后端需免鉴权（见 §3）；新选择走 `POST /api/agent/{id}/command setModel` 或
  新建会话 `llm_model_id`，非旧 PATCH conversation。

### 页面与组件
- `web/src/pages/ChatPage.jsx`（296 行）：
  - `9,16-17,26-27` `useThreads(identityId)`/`useAuth`/`useThreadIsRunning`；
  - `31-32` `useUiStore.artifact` 单 artifact；`42` `useProjects(identityId)`；
  - `62-65` activeThread；`95-119 handleThreadCreated/ModelChanged/ProjectChanged` 依赖旧
    conversation 响应 `llm_model_id/effective_model_id/project_id/project_name/cwd`；
  - `135-156` ChatSidebar props；`224-240` ChatThread props（model/cwd/project 回调用旧结构）；
  - `243-256` ArtifactPane 单文件面板。
  改为新 session snapshot/command 状态、项目按 cwd、ArtifactPane 会话 artifact 列表（任务 5.x/6.x/
  7.10）；保留布局/分栏/视觉 token。
- `web/src/components/chat/ChatSidebar.jsx`（899 行）：
  - `29` 直接 `updateConversationTitle` 旧 API → 改 `PATCH /api/sessions/{id}`；
  - `33` `useThreadIsRunning` → 新 session runtime/running store；
  - `260-276` identity 名展示仅频道用，保留但线程不依赖；`323-349` `projectKeyOf` 优先
    `thread.projectId` / `thread.projectName`，改为 cwd 与 projects.root_dir 匹配（任务 5.10/5.11）；
  - `439-448` 改名事件 `thread-title-updated`；`753-760` 项目标签渲染沿用可，字段适配。
- `web/src/components/Thread.jsx`（1648 行）：
  - `33` `useThreadStore/useThreadIsRunning`；`91,140,725-760` `StepStatus`/Context 旧 step_status
    展示（需替换为简化 `ProcessFold`，任务 6.2/6.3/6.6）；
  - `149-161` 附件 metadata 读取与 `/api/chat/files/` URL 拼接（改新附件 URL `/api/sessions/{id}/files/...`）；
  - `156-236,388-480` `MessageAttachments` 预览/下载走 `openArtifact({name,url,mime})` 单 artifact
    （改会话 artifact 列表选中模型，保留预览交互）；
  - `1256-1320 ProjectPicker`、`1328-1460` 模型/项目选择与 `changeCwd`/`handleProjectChange`
    调用旧 conversation PATCH（改 command/新建参数）；`1459-1493` `useAuth identityId`、init/send；
    `1472-1503 onNew` 调旧 `sendMessage`；`1536` StepStatusProvider。
- `web/src/components/chat/ArtifactPane.jsx`（70 行）：当前只显示 `uiStore.artifact` 单文件并复用
  `FilePreviewPane`（`1-12,34-64`）；改为会话 artifact 列表 + 选中预览，保留标题/宽度/关闭/移动
  遮罩外观；不新增 diff tabs（任务 7.10/7.11）。
- `web/src/components/preview/FilePreviewPane.jsx`（192 行）：`40-192` 接受 `{name,url,mime}` 通过
  `fetch(url,{headers:getAuthHeaders()})` 预览文本/PDF/图片等；新 `/api/fs/file`、`/api/sessions/{id}/files`
  仍返回原始内容，可保留组件；若 chat 路由免 JWT 则 header 非必需，保留不影响。
- `web/src/lib/uiStore.js`（11-13）：单一 `artifact` 状态；可扩展为 `{selectedArtifact, paneOpen}` 或
  保持单选中项 + 会话 artifact store（任务 7.10）；注意持久化仅 sidebarCollapsed。
- `web/src/pages/FilesPage.jsx`（657 行）：使用 `/api/disks/default`（`BASE` 28,81,182）与
  `FilePreviewPane` 592；无 identity 但受 auth_guard；单用户放行后无需改交互，仅确认全局 auth 不阻断。
- `web/src/locales/{zh,en}.js`：新增「处理过程/步骤/摘要/artifact 列表/空态/missing/renamed/运行状态/
  错误提示」键；旧 `chat.steps*` 可复用/替换，更新 `chat.artifact.*` 语义（任务 6.7）。

## 6. 测试与 fixture 影响

- Rust 既有测试需改/删：
  - `crates/actforce-core/src/projects.rs:746-1304` 中依赖 `owner_identity_id`/旧 `/api/chat` 的
    用例（`chat_api_creates_from_cwd_and_returns_resolved_project` 约 1029-1130、
    `linked_identities...` 约 1194+）改为单用户 CRUD/新 `/api/agent/new` 场景（任务 2.11/2.14）；
  - `crates/actforce-core/src/database.rs:486-507 conversations_persist_their_agent_backend` 删除；
  - `crates/actforce-core/src/chat.rs` 文末旧 chat 测试（如有）删除/迁移到新 `routes` 集成测试；
  - `crates/actforce-core/src/app.rs:930-1022` 保持频道/license测试，补单用户接口无 auth 断言；
  - `crates/actforce-core/src/fs_browse.rs` `mod tests` 保留并补 `/api/fs/file` 越权测试；
  - `crates/quickpi/src/runtime.rs` 测试随旧 runtime 删除/迁移到新 `quickpi_backend` faux 测试；
  - `crates/actforce-core/src/quickpi_runtime.rs` `mod tests` 删除。
  - 新测试按 tasks.md 2.x/3.x/4.x/7.x/8.x/9.x 建；fodelta 缺失时显式 skip。
- 前端逻辑测试：目前只有 `web/src/lib/directory-picker.test.mjs`；按 tasks.md 5.x/7.9 新增
  `web/src/lib/agent/*.test.mjs`（streaming-message/session-state/message-keys/message-display/
  artifacts/wire）与 stream bus 测试（订阅合并、seq 去重、gap 后重订阅）。`web/src/lib/threadStore.js`
  的旧逻辑测试不存在，无需保留旧 fixture。
- 依赖/构建测试：Cargo.lock 新增 `rquickjs` 等后 CI 需 `cargo check --workspace`；确认
  `web/package.json` 无新增依赖（复用 React/zustand）。桌面打包需带 fodelta 二进制与 `FODELTA_BIN`
  发现（任务 7.12）；CI 无 fodelta 时 checkpoint 相关测试标注 skip，仅跑工具来源 artifact 与降级路径。

## 7. 任务编号对应速查

| 影响面 | 主要任务 |
|---|---|
| 模块/契约/依赖冻结 | 0.1-0.8（本目录三份文档） |
| v3 存储/索引/单用户 API/迁移/旧 chat 删除 | 1.1-1.4, 2.1-2.17 |
| 运行时/HarnessBackend/恢复/队列 | 1.2-1.3, 3.1-3.13 |
| `/stream` hub/frontend bus/重连 | 4.1-4.8 |
| 前端数据层/分页/草稿/项目模型/侧栏 | 5.1-5.12 |
| 简化过程/展示/i18n | 6.1-6.8 |
| checkpoint/artifact/预览 | 7.1-7.13 |
| AgentCore adapter | 8.1-8.8 |
| codemode/MCP/subagent | 9.1-9.10 |
| 清理/文档/CI/打包归档 | 10.1-10.6 |
