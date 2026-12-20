# Design

## Context

当前 ActForce 事实：

- `crates/actforce-core/src/chat.rs` 通过 `/api/chat/ws` 维护 `init/user_message/token/step_status/
  attachments/queued/processing/done/error/snapshot` 事件，按 `identity_id` 多路复用；
- 会话持久化为 `conversations` + `messages`（`database.rs`、`migrations/0001_initial.up.sql`），
  assistant 只保存最终纯文本，`content_json` 主要保存用户附件；
- `crates/actforce-core/src/quickpi_runtime.rs` 为每个会话创建 `InMemorySessionRepo` 的
  `QuickPiRuntime`，历史由 `get_messages_by_conversation` 转成 `HistoryMessage { role, content }`
  再 `hydrate` 回灌；`crates/quickpi/src/runtime.rs` 把 `AgentEvent` 压成
  `Token / Step / Done / Error`，除 `AgentCore` 外无 `Attachments` 产出；
- `crates/quickpi-harness/src/session/types.rs` 已包含完整的 `Entry` / `LaneRecord` /
  `SessionStorage` / `SessionRepo` / `SessionTree` 模型，但只接了 `InMemorySessionRepo`；
- 前端 `web/src/lib/threadStore.js` 用 1 秒批处理 token、`done` 后 reload 后端，`snapshot` 由内存
  `buffer` 拼接文本；`web/src/components/Thread.jsx` 只有文本与 `StepStatus` 列表；`ArtifactPane`
  是单文件预览；
- 现有 `web/src/lib/stream/{bus,relay,worker}.js` 已有 SharedWorker/leader tab + seq 订阅的通道流
  总线，可扩展为 agent 事件通道；
- 产品未发布，无需旧数据迁移。

Pi Star 参考事实：

- `crates/pi-star-core/src/agent/session_store.rs` 的 `V3SessionRepo` / `V3SessionStorage` 把
  `pi-star-harness` 的 `Session` 持久化为 v3 JSONL（`crates/pi-star-core/src/session.rs` 读写、
  branch、tree、context、stats）；
- `crates/pi-star-core/src/agent/harness_backend.rs` 直接以会话文件驱动 `AgentHarness`，提供结构化
  `agent_event_to_wire` 事件与 prompt/steer/followUp/abort/compact/model/tool 命令；
- `crates/pi-star-core/src/artifacts.rs` 合并工具写入与每轮 fodelta checkpoint 改动文件；
  `checkpoints/{fodelta,store,manager,turns,status}.rs` 负责基线、每轮 commit、记录与恢复；
- `ui/src/lib/{types,session-state,streaming-message,message-keys,message-display,session-artifacts}.ts`
  与 `ui/src/components/{SessionArtifactsPane,TurnChanges,TurnFiles}.tsx` 是前端状态层与 artifact
  展示参考；
- `pi-star` 单用户本地模型，无多 identity 作用域。

## Goals / Non-Goals

**Goals:**

- 会话 v3 JSONL 文件为唯一 transcript 事实来源，会话 id 即 conversation id。
- QuickPI 运行时直接绑定持久化 `SessionRepo`，不再从 SQLite 回灌纯文本历史。
- 结构化存储与流式传输文本/思考/工具调用/工具结果/附件/usage/compaction 等。
- agent-core 作为兼容引擎写入同一套会话结构并产生同样可渲染的事件/记录。
- 保留 codemod、MCP、subagent profile，并在会话会话内正确记录工具选择/模型/思考等级/子代理关系。
- 每轮 fodelta checkpoint 记录改动文件；artifact 聚合、列表、轮次 chips 可用；artifact 内不展示 diff。
- 保持 ActForce 现有页面布局与视觉风格；思考与处理过程简化展示。
- AI 会话/项目/文件/上传链路的单用户化，参考 Pi Star。

**Non-Goals:**

- 不迁移 `messages` 旧数据，不保留旧 `/api/chat/ws` 协议兼容层或旧表双写。
- 不重构频道、客服、连接器等已有 identity 子系统；它们可以暂时保留现有 identity 数据与接口。
- 不实现 artifact diff 查看器、checkpoint diff/blob 路由、编辑器/文件树/终端/Git 面板。
- 不移植 Pi Star 的完整 process fold/notices/trace/minimap/Agents 面板等重 UI；保留数据能力以便后续补。
- 不引入 Node PI (`pi --mode rpc`) 后端；引擎仍为 QuickPI 与兼容保留的 agent-core。
- 不做旧 fodelta 仓库或旧会话文件迁移；新会话从空开始。

## Decisions

### 1. 单用户模型与 API 边界

- AI 会话、会话文件、项目、上传、文件浏览、artifact、agent 命令与 `/stream` 均不再要求
  `X-Identity-Id` / JWT，也不做 owner 过滤；服务端在本地单用户上下文运行。
- `projects` 去除 `owner_identity_id` 与用户级唯一约束，保留 `id / name / root_dir / is_default /
  created_at / updated_at`，全局最多一个默认项目；删除项目不删除磁盘目录与会话文件。
- 会话所属项目由会话 header 的 `cwd` 与 `projects.root_dir` 匹配解析（找不到则按会话 cwd 兜底），
  不再在 SQLite 保存 `conversations.project_id`。
- 频道/客服/连接器仍使用现有 identity/JWT/通道表与 `/api/channels/ws`，本变更不修改其权限模型；
  chat 新路由不经过 identity 解析中间件。管理类接口如仍依赖现有登录态则保持原样。

API 草图：

```text
GET    /api/sessions?details=1
POST   /api/agent/new                    {cwd?, llm_model_id?, backend?}
GET    /api/sessions/{id}?tail=&before=  → SessionSnapshot
PATCH  /api/sessions/{id}                {name}
DELETE /api/sessions/{id}
GET    /api/sessions/{id}/entries
GET    /api/sessions/{id}/context
GET    /api/sessions/{id}/artifacts?leafId=
GET    /api/sessions/{id}/checkpoints
POST   /api/agent/{id}/command           {type: prompt|steer|followUp|abort|compact|
                                          setModel|setThinkingLevel|setTools|...}
GET    /api/agent/running
GET    /stream                           WS 通道：agent:<id>、sessions:status
```

- 移除旧 `POST /api/chat`、`/api/chat/conversations*`、`/api/chat/ws`、SQLite `messages` 表与
  `messages` 查询函数；上传/文件服务改为按会话 id 存放与访问（可保留 `/api/chat/upload` 路径或
  迁到 `/api/sessions/{id}/files`）。
- `SESSION` 文件路径：

```text
<ACTFORCE_DATA_ROOT>/agent/sessions/<encoded-cwd>/<timestamp>_<sessionId>.jsonl
<ACTFORCE_DATA_ROOT>/files/chat/<sessionId>/...
<ACTFORCE_DATA_ROOT>/cache/session-index.json
```

### 2. 会话数据模型与 V3 存储

- 移植 Pi Star 的 v3 读写与存储适配器：
  - `session.rs` 的 v3 JSONL 解析/追加、header、entry 转换、branch/tree/context 投影、中断修复辅助
    按 ActForce 需要裁剪；
  - `agent/session_store.rs` 的 `V3SessionRepo` / `V3SessionStorage` 实现
    `quickpi_harness::session::SessionRepo / SessionStorage`；
  - 放在新模块 `crates/actforce-core/src/sessions/`（或独立 `actforce-session` crate），不修改
    vendored `quickpi-harness` 的抽象。
- 会话 header：`{type:"session", version:3, id:<uuid>, timestamp, cwd, parentSession?}`；
  `id` 作为会话/API id。Entry 使用 `quickpi-harness` 的 `Entry`（Message/ModelChange/
  ThinkingLevel/ActiveTools/Compaction/BranchSummary/Custom/Raw）并序列化为 pi v3 行。
- `AgentMessage` 使用 `quickpi-agent::message` / `quickpi-ai::types` 结构化类型：
  user 文本/图片/附件块；assistant text/image/thinking/toolCall 块；toolResult
  `toolCallId/toolName/content/isError/details/durationMs/usage`；custom 消息用于 process/子代理事件等。
- 会话级设置写为 Entry，不写回 SQLite 会话表：
  - 模型：`model_change`；
  - 思考等级：`thinking_level_change`；
  - 工具/预设：`custom` entry `customType = "actforce:tool-selection"`，data 含 tools/preset；
  - 引擎选择：`custom` entry `customType = "actforce:backend"`，data `{backend:"quickpi"|"agentcore"}`；
  - 标题：`session_info` entry；compaction/branch summary 使用 harness 原生 entry；
  - checkpoint 使用 `customType = "actforce:checkpoints"`；
  - 子代理：child header `parentSession`，自定义 `actforce:subagent-status/result` 条目。
- 会话元数据从文件读取并建立缓存索引（参考 `session_index.rs`）：按文件 mtime/size/revision 缓存行
  信息（id、title、cwd、project、model、running、parent/child、统计），列表默认只读索引，详情走
  `GET /api/sessions/{id}`。
- 读取历史 `GET /api/sessions/{id}` 返回：`{sessionId, filePath, info, leafId, tree?, snapshotRevision,
  context:{messages, entryIds, hasMore, oldestEntryId}, stats, turnCheckpoints}`；`context` 使用
  pi-star 的 active branch 切片 + `tail/before` 分页 + `deferThinking/deferMedia`（返回缩略预览与
  延迟加载入口，避免大 base64/长思考首屏传输）。
- 不做旧数据迁移：新迁移删除/移除 `conversations`、`messages` 表及相关模型函数；首次启动只扫描目录
  下已有新会话文件，旧 SQLite 记录不再读取。

### 3. 会话运行时（QuickPI HarnessBackend）

- 以 Pi Star `HarnessBackend` 为蓝本实现 `SessionRuntime`：
  - registry 按 session id 管理运行中的 `HarnessBackend`（idle TTL 回收、in_flight 计数、running 查询）；
  - 从会话文件打开 `Session`（`V3SessionRepo`），模型通过现有 ActForce 模型配置解析，工具注册表
    包含内置文件/bash 工具、skills、MCP、codemod、Agent(subagent)；
  - workspace = 会话 header.cwd（项目根目录或默认项目），allowed roots 包含项目目录、附件目录与 disks；
    不再创建/使用 `<agent_dir>/workspace/<id>` 作为产品会话 cwd；
  - 系统 prompt/context files/skills 沿用 Pi Star 组装思路，但文案与产品约束使用 ActForce 现有 prompt，
    严格保留 `ACTFORCE_DATA_ROOT` 隔离，不触碰 `~/.pi`。
- 会话命令面（参考 `harness_backend.rs` 的 `run_command`）：
  - `prompt`：写入 user message entry 后返回/确认；支持 `streamingBehavior: steer|followUp`、图片与附件
    路径；prompt 在 compaction 进行时 parked，结束后 FIFO flush；没有 15s 客户端超时（等待 user entry
    落盘）；
  - `steer` / `followUp`：运行中注入队列；`abort` 终止当前 run；`compact` / `abortCompaction` 手动压缩；
  - `setModel` / `setThinkingLevel`：空闲时写 Entry 并更新运行时；运行中锁定（返回 busy 错误）；
  - `setTools` / 预设：更新 active tools；`stopSubagent` / `resume` 等子代理命令；
  - `setAutoCompaction` 等设置命令。
- 删除 `hydrate` 与 SQLite 历史读取：新 runtime 启动直接打开持久化 `Session`；进程重启后从会话文件
  恢复上下文，未完成运行标记为 interrupted；读取/打开时调用移植的
  `repair_interrupted_tool_calls` 补齐中断 toolResult。
- 事件输出直接采用 pi 结构化事件协议（见下节），不经过 `QuickPiEvent` / `ChatEvent` 有损压缩；
  `quickpi::runtime` 的旧适配层可替换为新 `HarnessBackend` 或重写为薄选项构造层。

### 4. 结构化事件协议与流总线

- 服务端 wire 事件（camelCase JSON）参考 Pi Star：
  - `agent_start` / `agent_end`、`turn_start` / `turn_end`；
  - `message_start` / `message_end`（消息 JSON：结构化 AgentMessage）；
  - `message_update`（`assistantMessageEvent`：`text_start/text_delta/text_end`、
    `thinking_start/thinking_delta/thinking_end`、`toolcall_start/toolcall_delta/toolcall_end`、
    `done/error`）；
  - `tool_execution_start` / `tool_execution_update` / `tool_execution_end`（保留 `toolCallId`、
    `toolName`、`args`、`partialResult`、`result`、`isError`；嵌套 codemode 事件按 Pi Star 规则裁剪）；
  - `retry_scheduled`、`compaction_start` / `compaction_end`、`turn_checkpoint`；
  - 兼容扩展：`process_update` / `process_end`（agent-core 步骤过程，见下节）。
- 客户端过滤与裁剪参考 `agent-event-wire.ts`：丢弃 `turn_start/turn_end/entry_appended` 等无关事件、
  去签名、消息大字段裁剪/延迟加载、codemode snapshot 截断、嵌套工具事件瘦身。
- 流传输：
  - 复用/扩展现有 `web/src/lib/stream/` SharedWorker + leader tab + BroadcastChannel 架构，新增
    `agent:<sessionId>` 与 `sessions:status` 通道，替换旧 `/api/chat/ws` 身份多路复用；
  - 服务端参考 `crates/pi-star/src/stream/` 建 channel Hub：环形事件缓冲（agent 通道按字节预算，如
    8 MiB）、每事件 `seq`、订阅游标恢复、gap 时返回需重新拉快照的信号；
  - `agent:<id>` channel 首次订阅发送当前运行状态/最近事件或从会话文件生成快照；客户端收到 gap/
    断线后重新 `GET /api/sessions/{id}` 以文件为准重建 transcript，再恢复实时事件；
  - `sessions:status` 推送会话列表索引变化与 running 集合，避免每个页面轮询。
- 命令通过 HTTP `POST /api/agent/{id}/command` 提交，与事件流解耦，避免 WS 读循环被 compaction 等
  长命令阻塞；命令结果与事件序号一致性由会话文件和 `seq` 快照保证。
- 会话标题自动命名：可在首条 prompt 落盘后生成并在空闲时更新 `session_info` entry；首版可保留现有
  简单截断策略，后续再接模型命名。

### 5. AgentCore 兼容层

- 定义引擎无关的运行时接口（会话注册、命令路由、事件广播、落盘入口）；QuickPI 与 AgentCore 各实现
  一份 adapter，默认引擎 QuickPI；会话文件中的 `actforce:backend` entry 记录选择，运行中不可切换，
  空闲时可切换，下一次 prompt 生效。
- AgentCore adapter：
  - 复用现有 `agent-core` 的 `ChatLoop`/步骤执行与工具能力，但不再直接读写 SQLite messages 或旧
    `ChatEvent` 协议；
  - 用户/助手文本写入标准 v3 message entries；每个 step 状态在运行中以 `process_update` 扩展事件
    流式发出，结束后写成 `custom` message entry（`customType = "actforce:process"`,
    `display = true`，含 `id/status/type/content/progress`），历史读取时投影为过程条目；
  - 令牌增量翻译为 `message_update`（text_delta），最终文本作为 assistant message；`attachments`
    产出翻译为 artifact/附件事件并写入 message/tool 内容；
  - 引擎配置（模型、skills、工具预设）仍从 ActForce 现有设置读取，模型变更/切换同样写标准 Entry。
- 旧 `/api/chat` 非 Agent/纯 LLM 直连路径不保留；所有对话统一走会话运行时。

### 6. codemode、MCP 与 subagent profile

- **工具注册表**：统一构建 `HarnessTool` 列表，来源包括内置工具（read/grep/find/ls/bash/write/edit）、
  skills、MCP 工具、codemode 工具与 Agent 子代理工具；按会话 `actforce:tool-selection` entry 与运行时
  配置文件决定 active tools / loadout preset / 可用 write-capable 工具。
- **codemode**：移植 Pi Star `crates/pi-star-core/src/agent/codemode_tool.rs` 与
  `pi-star-codemode` 所需的源码/执行模型，保留嵌套工具调用事件（父 `toolCallId`、子 id）并在客户端
  按 Pi Star 规则瘦身；工具执行权限受会话 tool loadout 与 allowed roots 约束。
- **MCP**：复用 ActForce 现有 MCP 配置/设置来源，接入 Pi Star 的 MCP runtime/tool bridge 能力，将
  MCP 工具注入 harness 工具列表；会话只需记录 active tool/loadout entry，MCP server 配置与凭据仍在
  现有设置存储，不写入会话文件。MCP 只读/写权限遵循会话工具预设。
- **subagent profile**：
  - profile 配置保存在现有应用配置/设置（名称、prompt 片段、允许/禁用工具、model/thinking 覆盖、
    是否允许写入/危险工具）；
  - `Agent` 工具创建 child session：新 v3 会话文件，header `parentSession` 指向父会话，写入
    `actforce:subagent-status/result` custom entries；child 继承或覆盖模型/思考等级；child 会话 cwd
    默认父会话 cwd；
  - `get_subagent_result` / `stop_subagent` / `resume` 能力按 Pi Star harness 语义实现；只允许操作
    自己有父关系的子会话；运行中的子会话禁止删除；
  - 首版保证运行时与数据模型完整，Agents 面板可作为后续 UI；会话列表/索引需能识别父子关系与状态，
    子会话结束状态写入 terminal entry 并使用 `interrupted` 修正重启残留状态。

### 7. fodelta 每轮 checkpoint 与 artifact

**Checkpoint：**

- 移植 Pi Star `checkpoints/`：
  - `fodelta.rs` 仅允许 `init/commit/diff/log/show/status`，禁止 `restore/rollback`；处理
    `FODELTA_BIN`/随包路径发现与版本探测、超时与输出上限；
  - `store.rs` 打开/初始化 `.fodelta`，外来源或祖先仓库返回明确状态而不写入；
  - `manager.rs` 按 cwd 互斥锁协调 baseline/commit/reconcile，`commit_turn` 在 worktree 有变化时提交，
    记录 `files`（来自 `diff --name-status`）到 `actforce:checkpoints` custom entry；
    记录字段：`format/cwd/kind(baseline|turn)/turn/oid/parent/afterEntryId/message/createdAt/files`；
  - 首次 prompt 前 `ensure_baseline` 提交 `actforce: session start` 基线；每个 run 结算
    （含 aborted）后执行 `commit_turn`；空改动不提交；启动/读取时 reconcile 恢复“commit 成功但 entry
    未写入”的窗口；
  - `afterEntryId` = 该轮最终 assistant entry id，用于把改动文件映射到回答；多个 session 共用同一
    cwd 时共享 `.fodelta`，UI 文案使用“文件变更”而非“仅本会话”。
- 会话读取返回 `turnCheckpoints`；结算提交后通过 `agent:<id>` 推送 `turn_checkpoint` 事件。
- 不做 diff 展示：不移植/不暴露 checkpoint diff 与 blob 对比路由；artifact 页面不显示 diff；仅使用
  checkpoint 的改动文件列表与元数据。

**Artifact 聚合：**

- 通用 artifact 模型（适配 ActForce 通用产品，不限于代码文件）：

```rust
Artifact {
    id?: String,
    kind: "file" | "url" | "document" | "image" | "custom",
    file_path: Option<String>,       // 本地绝对/规范化路径
    relative_path: Option<String>,
    url: Option<String>,
    name: String,
    mime: Option<String>,
    preview: Option<Value>,          // 预览方式/对象引用
    after_entry_id: Option<String>,  // 可映射到回答/轮次
    turn: Option<u32>,
    last_write_at: Option<i64>,
    writes: usize,
    status: Option<"added"|"modified"|"renamed"|"deleted">,
    original_path: Option<String>,
    sources: Vec<"tool"|"checkpoint"|"engine">,
    missing: bool,
}
```

- 服务端 `GET /api/sessions/{id}/artifacts?leafId=` 按 active branch 聚合：
  1. 成功 `write/edit/apply_patch` toolCall 的路径（从 assistant toolCall input 与对应成功
     toolResult 提取，失败调用忽略）；
  2. 每个 checkpoint turn 记录的 `files`（覆盖 bash/脚本/格式化等所有工作区改动）；
  3. 引擎/工具产出的附件或输出（`Attachments` / `artifact` 事件写入 message/custom entry 后投影为
     `kind` 非 file 或带 url 的 artifact）。
- 合并规则参考 `artifacts.rs`：同路径聚合 `writes` 取最大、`lastWriteAt` 取最大、`sources` 并集、
  最新状态覆盖旧状态；删除不新增行；先前记录但磁盘不存在的文件保留并标 `missing`；rename 保留
  `originalPath`；按 session 文件 revision 缓存，仅轻量刷新 missing。
- 每轮 chips 另由 session snapshot 的 `turnCheckpoints` + 当前加载 transcript 的本地工具写入事件合并，
  保留 Pi Star 的 live+server 合并模式但共用同一 artifact 字段。

### 8. 前端数据层与展示

**数据层：**

- 保留 ActForce 现有 ChatPage/ChatSidebar/Thread/ArtifactPane/FilePreviewPane 视觉 token、布局、项目
  选择器、模型选择器与附件交互；替换数据管线：
  - `types`（JS/TS 类型镜像后端 wire 消息）、`agent-event-wire`（裁剪/过滤）、`streaming-message`
    （流式助手消息 reducer/store）、`session-state`（transcript reducer：messages/entryIds/早期
    toolResult/phase/compaction，规范 toolResult 去重、reset/settle 清理）、`message-keys`（entry id
    与临时 live key 平滑过渡，至少实现追加/历史页不抖动）、`session-artifacts`（本地聚合与合并）；
  - `threadStore.js` / `useThreads` 重写：REST 读取 snapshot（tail/before 分页）建立初始 transcript，
    订阅 `agent:<id>` 通道事件；不再 1s 批量、不再 `done` reload、不再用内存 snapshot 拼字符串；
  - prompt 乐观显示用户消息但以服务端 user entry 落盘确认为准，失败时把文本/附件恢复回 composer
    （参考 `prompt_rejected` 与 `prompt_recovered` 测试思路）；
  - 历史分页加载保持阅读锚点（先做简单 scroll 锚定，复用 Pi Star `chat-lazy-load` 思路的关键部分）。
- 会话与项目数据：会话列表来自 `/api/sessions?details=1` + `sessions:status` 通道推送/变更更新；
  会话项目归属由 cwd 匹配项目根目录；新建会话不再先写空会话，首次发送时创建会话文件，或按现有
  draft 流程调整为点击新建仅进入草稿态，发送时 `POST /api/agent/new`。保留现有模型/项目选择器行。

**展示（简化，保持 ActForce 观感）：**

- 用户消息：文本 + 附件 chips（沿用现有 `MessageAttachments` 与预览/下载能力）。
- 助手消息：最终回答 Markdown 沿用现有样式；将思考和工具调用收拢为一个「处理过程」折叠区：
  - 流式中显示紧凑状态行（如工具数/当前步骤/耗时），结束后默认折叠为一行摘要；
  - 展开后显示简略步骤列表：工具名 + 参数/结果摘要 + 状态（成功/失败/interrupted）、思考文本
    预览（可截断）；不实现逐工具完整卡片、复杂 process fold 记忆与 notice 体系；
  - 错误/中断/压缩提示用简单小标签或一行提示；
  - agent-core 的 process entry 与 QuickPI tool 事件共用该折叠区的条目渲染。
- Artifact 展示：
  - 回答下方：按 `afterEntryId` 展示本轮的改动文件 chips（折叠超限，点击打开预览）；
  - 右侧 `ArtifactPane`：保留当前外观与预览能力；打开时展示会话 artifact 列表，选中条目后在当前
    面板内用 `FilePreviewPane` 预览（文件/图片/文档/url 等）；消息附件按钮仍可直接打开对应预览；
    不展示 diff 或 diff tabs；`missing`/renamed 状态简单标注。
- 保持现有中英文 i18n、主题与响应式开关；新组件只引用现有 token/样式工具。

### 9. 迁移与清理

- 数据库新迁移：
  - 删除 `messages` 表与索引；删除 `conversations` 表与索引；不迁移数据；
  - 重建 `projects` 为单用户表（移除 `owner_identity_id` 与用户级唯一约束，保留全局单默认约束）；
  - 其他业务表（channels/support/users/models/skills/settings 等）保持不变。
- 删除/替换后端旧 chat 实现与模型字段：`Conversation`/`Message` 相关结构、`/api/chat` 旧路由、
  `database.rs` 消息函数、`agent-core` 对 SQLite 对话表的直接依赖；`quickpi` 旧事件适配层按新 runtime
  调整。
- 测试策略以新会话为准：不写旧数据兼容测试；gated fodelta 测试在缺少二进制时明确 skip/mark 而不是
  静默通过。

## Implementation Layout

依赖方向：`quickpi-harness` / `quickpi-agent` / `quickpi-ai`（vendored，尽量不改）← 引擎与会话
adapter（`actforce-core` 内或独立 `actforce-session`/`actforce-agent` crate）← HTTP/WS/流总线路由
← 前端数据层 ← 页面组件。Pi Star 代码按职责移植到对应层，不引入对 `pi-star-*` crate 的运行时依赖。

```text
crates/actforce-core/src/
  sessions/
    mod.rs            会话入口、id 解析
    store.rs          V3SessionRepo/V3SessionStorage（v3 JSONL + harness traits）
    codec.rs          pi v3 entry <-> harness Entry/AgentMessage 编解码
    repo_ops.rs       branch/leaf/tree、context 分页投影、session 设置解析
    index.rs          会话索引缓存、项目/关系解析
    repair.rs         中断 toolCall 修复
    custom.rs         actforce:* custom entry 读写
  agent_runtime/
    mod.rs            统一引擎接口、注册表、路由命令分发
    session_runtime.rs 懒打开/回收/running/in_flight
    quickpi_backend.rs  HarnessBackend（复用 quickpi-harness）
    agentcore_backend.rs
    events.rs         AgentEvent/AssistantMessageEvent -> wire JSON
    command.rs        prompt/steer/compact/model/...
  checkpoints/
    fodelta.rs store.rs manager.rs turns.rs status.rs
  artifacts.rs         artifact 类型与聚合
  stream/
    hub.rs ws.rs agent_source.rs sessions_source.rs
  routes/
    sessions.rs agent.rs projects.rs ...（拆分 chat.rs）
  chat.rs             薄路由/移除旧实现
crates/actforce-core/migrations/  新单用户/projects、删除旧 chat 表
web/src/lib/agent/
  types.js wire.js streaming-message.js session-state.js message-keys.js
  message-display.js artifacts.js
web/src/components/chat/
  ProcessFold.jsx SessionArtifacts(或复用 ArtifactPane) TurnFiles.jsx ...
```

- 每个新模块先在 Phase 0 冻结文件边界，避免 `chat.rs` 继续膨胀；旧 `chat.rs`/`agent-core`
  在切换完成前只做编译适配，不再新增功能。
- API/event/custom entry schema 作为 Phase 0 的显式交付物写入文档，前端与后端以同一份 JSON
  示例编写测试；禁止实现过程中静默改字段。
- 新增代码只通过 `SessionRuntime`/stream hub 访问运行时与事件，页面组件不直接知道
  `quickpi`/`agent-core` 类型细节。

## Testing / Acceptance

- Rust 单测/集成：
  - `V3SessionRepo`/`V3SessionStorage` 追加、重开、title/model/tool-selection/checkpoint custom entry
    往返、branch/leaf 切片；
  - QuickPI prompt 产生结构化消息与 tool entries、支持 steer/followUp/abort/compact、重启后恢复、
    中断 tool call 修复；
  - agent-core adapter 文本/process entry 与切换/锁行为；
  - codemode 嵌套工具事件裁剪、MCP 工具注入、subagent child session/profile/status；
  - fodelta 基线/每轮 commit/files 记录/reconcile（可用时）；
  - artifacts 聚合工具写入+checkpoint+engine 输出、missing/rename/失败工具忽略；
  - 单用户 API 无需 identity 且旧 chat 路由/表不存在。
- 前端逻辑测试（node --test，沿用现有 `.test.mjs` 风格）：
  - streaming reducer（文本/思考/toolcall 增量）、session-state（toolResult 去重重放/替换/重置）、
    message key/alising、artifact 合并/missing/来源并集、事件过滤/裁剪；
- 验收场景：
  1. 新建项目→新建会话→发送带附件消息→QuickPI 调用 write/bash → 回答下方出现轮次文件 chips →
     右侧 artifacts 列表包含产出文件且可预览；
  2. 工具执行中/流式思考只显示简化处理过程摘要，展开可见步骤；完成后自动折叠，最终回答正常渲染；
  3. 运行中断/进程重启后重新打开会话显示 interrupted 状态且历史完整；
  4. 断线重连后不会重复/丢失消息，历史分页可加载更早消息且不跳动；
  5. 切换模型/思考等级/工具预设写入会话 entry，重新打开后保持；agent-core 会话也可正常流式与恢复；
  6. 运行中切换模型被拒绝，压缩期间发送 prompt 被 parked 并在压缩结束后执行。
