# 主动工作频道（Work Channels）

主动工作频道（`channels.kind = "work"`）是在现有频道容器上为
[AutonomyAgent](autonomy-agent.md) 提供的一个薄适配层与工作台：频道主时间线是参与者与
交互会话的对话入口，占据左侧主要区域；目标/规则/状态控制、参与者与每次执行生成的只读
执行记录统一放在右侧工作栏。工作面不引入新的任务/运行数据库表，也不重复实现调度器。

代码：`crates/actforce-core/src/channels/work/`；前端：
`web/src/components/channels/WorkbenchView.jsx`、`WorkExecutionPanel.jsx`。

## 概念与绑定模型

- 频道能力：`channel_messages = allowed`、`threads = [public]`（仅系统控制器可创建执行记录
  线程）、`presentation = workbench`、`sections = [settings, agent]`。
- 工作频道与一个 `AutonomyAgent` **1:1 绑定**：绑定关系保存在 AutonomyAgent 状态文档的
  `channelId` 字段（不新增表）；agent id 由频道 id 确定性生成（`work_<channel_id>`）。
  一个频道不能绑定第二个 agent，一个 agent 也不能被多个频道复用；绑定丢失时接口返回
  `work_binding_missing`，不会静默重建。
- 一个绑定 Agent 固定拥有三个独立 QuickPI v3 会话（共享同一份 `AutonomyState`）：
  - **交互会话**：对接频道主时间线，负责回复参与者、记录目标/规则与摘要；默认没有
    bash/edit/write 等重工具。
  - **思考会话**：按目标、事件与 `next_think_at` 运行，维护 `plan` 并下发执行指令，通过
    `notification.requested` 请求对外通知；不直接写频道消息。
  - **执行会话**：单飞执行任务，可并行调用多个 subagent 并批量收集结果；每次运行生成一条
    只读执行记录 thread。
- 频道配置：`channels.agent` 作为共享默认配置（`system_prompt` 工作原则、`tools`、`model`、
  `max_turns`）传给角色会话，角色工具收紧由 AutonomyAgent 策略处理；`channels.settings`
  只保存 `WorkSettings { thinking_interval_secs }`。目标、规则、计划、状态、启停统一在
  `AutonomyState`，不在频道设置里双写。

## 创建与参与者

### 创建流程

1. `POST /api/channels { "kind": "work", "name": "..." }`：在同一流程里创建频道并创建、
   绑定唯一 AutonomyAgent，初始状态为 `stopped`、目标为空；任一步失败会回滚频道和 agent，
   不留下孤儿。请求里携带的 `recipients` 不会自动成为工作频道成员。
2. 频道默认参与者恰好为 **创建人（`owner`）+ 绑定的 Agent**（虚拟身份
   `agent:<channel_id>`）。Agent 作为常驻虚拟参与者展示，不写入 `user_identities`，不能被
   移除；owner 也不能被移除。
3. 其他工作区成员需要由 owner 或工作区管理员显式添加。添加后立即可读取频道既有历史消息、
   当前 `/work` 快照与执行记录并参与聊天；移除后立即失去读取、发言、快照、执行记录与会话
   查看权限，已建立的频道 WS 连接也不会再收到后续频道事件（重新添加后恢复）。

### 成员管理接口

```text
GET    /api/channels/{id}/participants           参与者列表（所有参与者可见）
POST   /api/channels/{id}/participants           { "identity_id": "ui_bob" }（owner/管理员）
DELETE /api/channels/{id}/participants/{identity}（owner/管理员）
```

- 重复添加、移除不存在的成员是幂等操作；移除 owner/agent 返回明确冲突错误。
- 单次添加/移除会广播 `channel.update` 事件，客户端据此刷新参与者列表。

### 权限矩阵

| 操作 | 普通成员（`member`） | owner / 工作区管理员 |
|---|---|---|
| 读取频道、历史消息、`/work` 快照、执行记录 | 允许 | 允许 |
| 主时间线聊天（触发交互会话） | 允许 | 允许 |
| 查看执行记录会话（实时/回放） | 允许 | 允许 |
| 修改目标/规则（`PATCH /work`） | 403 | 允许 |
| 启停/暂停/恢复（`POST /work/...`） | 403 | 允许 |
| 修改思考间隔（`PATCH /settings`） | 403 | 允许 |
| 添加/移除参与者 | 403 | 允许 |
| 归档/删除频道 | 403 | 允许 |

- 可见性按**参与者集合**而不是工作区全员：非参与者请求频道详情、消息、`/work`、线程/执行
  记录返回 404/403，`GET /api/channels` 与 `/api/channels/sync`、WS 推送都只包含其可见的
  工作频道。
- 执行会话查看同样受保护：`/api/sessions/*` 的读取、搜索、重命名、删除、fork、checkpoints、
  媒体/思考读取等接口对 work execution session 要求 `X-Identity-Id` 为当前参与者或工作区
  管理员，否则返回 `403 work_execution_forbidden` 且不泄露内容/路径；缺少身份头同样拒绝。
  普通非工作会话保持原有行为（无 header 仍可访问）。`GET /api/sessions` 与
  `GET /api/sessions/search` 会按请求身份过滤掉不可见的 work execution session。
  `/api/agent/{id}/state`、`system-prompt`、`command`、`bash-output` 与 `/stream`
  （header 或 `?identity_id=`）也执行同一授权检查。
- 通过 `GET /api/channels/{id}/work/threads/{thread_id}/session`
  读取执行记录回放区间时，先经过频道参与者可见性校验。

## 主时间线对话桥接

- 只有当前参与者通过主时间线发送的 `sender_kind = "user"` 新消息才会被规范化并投递给
  **同一个**交互会话；`agent` / `system` 消息不会触发交互（防环）。所有人类参与者共享同一
  主时间线与同一交互会话，不按成员拆分；消息带发送者身份/显示名/消息 id。
- 输入按消息 id 幂等；Agent 回复以 `sender_kind = "agent"`、
  `sender_id = "agent:<channel_id>"` 写入主时间线并沿用 `message.create` 事件与 WS：
  - 回复幂等键：`client_msg_id = work-reply:<源消息 id>`；
  - 通知幂等键：`work-note:<event_id 或 message_id>`。
- 思考/执行会话不直接写主时间线；它们通过 `notification.requested` 交给交互会话生成对外
  文案，再由输出适配器写入频道。
- 暂停/停止只停止主动思考与新执行，**聊天仍可用**：在 `paused` / `stopped` 状态下用户消息
  仍能进入交互会话并收到回复；思考/执行队列保留但不运行。
- 对话中修改目标/规则时，交互工具按**源消息发送者身份**鉴权：仅频道 owner/管理员可生效，
  普通成员只能聊天；交互会话默认没有重工具，也不会阻塞思考/执行。
- 重启恢复时按持久化的回复键与控制器去重/日志恢复未回复消息，已回复消息不重复投递或重复
  回复。

## 工作接口与状态机

```text
GET   /api/channels/{id}/work               读取快照（参与者可见）
PATCH /api/channels/{id}/work               修改 goal / rules（owner/管理员）
POST  /api/channels/{id}/work/start         激活（owner/管理员）
POST  /api/channels/{id}/work/pause         暂停（owner/管理员）
POST  /api/channels/{id}/work/resume        恢复激活（owner/管理员）
POST  /api/channels/{id}/work/stop          停止并中止当前执行（owner/管理员）
GET   /api/channels/{id}/work/threads/{thread_id}/session  读取执行记录回放区间
```

### 快照

`GET /api/channels/{id}/work` 只返回摘要，不返回三个完整会话记录：

```jsonc
{
  "autonomy_agent_id": "work_...",
  "status": "active | paused | stopped",
  "goal": "...",
  "rules": ["..."],
  "plan": ["..."],
  "thinking_interval_secs": 300,
  "next_think_at": "...",              // 无调度时为 null
  "current_execution": {               // 无正在执行的运行时为 null
    "run_id": "...", "thread_id": "...", "status": "running",
    "started_at": "...", "session_id": "..."
  },
  "revision": 12,
  "updated_at": "..."
}
```

### 修改目标/规则

`PATCH /api/channels/{id}/work` 接受 `goal`（字符串或 `null` 清空）、`rules`（字符串数组）、
`revision`（可选乐观版本）。至少提供 `goal` 或 `rules` 之一；未知字段/非法类型返回
`400 invalid_work_patch`，版本过期返回 `409 revision_conflict`。写入 `AutonomyState` 并唤醒
思考会话（处于 `stopped`/`paused` 时事件排队，激活后执行）。

### 启动/暂停/恢复/停止

- `start` / `resume`：状态设为 `active`。存在 `goal` 时按 `thinking_interval_secs` 与
  `next_think_at` 驱动思考；`goal` 为空时即使 `active` 也保持空闲，不产生周期性模型调用。
- `pause`：状态设为 `paused`，清除 `next_think_at` 并停止主动思考/新执行；聊天和记录查询
  仍可用。对已停止的 agent 调用 `pause` 返回 `409 invalid_state_transition`；重复暂停幂等。
- `stop`：状态设为 `stopped`，清除思考调度，结算当前执行为失败（中止执行会话并停止未完成
  subagent）；重复停止幂等。
- 状态转换通过频道状态事件广播，控制接口返回最新快照。

### 思考间隔设置

通过现有 `PATCH /api/channels/{id}/settings` 提交 `{ "thinking_interval_secs": <秒> }`：

- 取值范围 `5 ..= 86400` 秒，默认 `300` 秒；
- 非法值/未知字段返回 `400 invalid_settings`，配置不变；
- 保存后同步到绑定控制器的思考调度，并发布状态事件。

### 错误码

| HTTP | code | 场景 |
|---|---|---|
| 400 | `invalid_settings` | 间隔超范围、settings 含未知字段 |
| 400 | `invalid_work_patch` | goal/rules/revision 类型或字段非法 |
| 400 | `not_work_channel` | 在非 work 频道调用 `/work` 或 `/participants` 接口 |
| 403 | `forbidden` | 普通成员调用控制、设置、成员管理或归档/删除 |
| 403 | `work_execution_forbidden` | 非参与者/缺少身份访问 work execution session |
| 409 | `revision_conflict` | `PATCH /work` 的 `revision` 过期 |
| 409 | `work_binding_missing` | 工作频道找不到绑定的 AutonomyAgent |
| 409 | `work_binding_conflict` | 重复绑定/多个绑定 |
| 409 | `invalid_state_transition` | 例如停止状态下调用 `pause` |
| 409 | `cannot_remove_owner` / `cannot_remove_agent` | 尝试移除受保护参与者 |

## 执行记录

- 执行会话每次运行时，控制器在执行开始前通知观察者，在所属工作频道创建一条只读 thread：
  - `root_message_id = null`、`is_private = false`、`locked = true`；
  - `settings.work_execution` 写入元数据：`run_id`、`autonomy_agent_id`、`session_id`、
    `role = "execution"`、`status`（`running | succeeded | failed | aborted | interrupted`）、
    `started_at`、`finished_at`、`directive`、`summary`、`error`、`entry_start`、`entry_end`。
  - 运行结束更新 `settings` 并广播 `thread.update`；运行中可在 `GET /work` 的
    `current_execution` 定位对应 thread。
- 只读保护：工作频道禁止用户手工创建 thread（`400 work_threads_read_only`）；向执行记录
  thread 发消息返回 `409 thread_locked`；`PATCH /api/threads/{id}` 不允许修改
  `settings.work_execution` 或解锁（`400 work_execution_readonly`）。普通 thread 列表接口
  在 work 频道仍返回执行记录（支持 `include_archived=1` 检索归档记录）。
- 过程查看：客户端从 thread 的 `settings.work_execution.session_id` 与
  `run_id`/`entry_start..entry_end` 获取本次运行区间：
  - 运行中：复用 `/stream` 的 `agent:<execution_session_id>` 与
    `/api/agent/{session_id}/state` 展示实时过程，并轮询/增量读取区间；
  - 已结束：调用 `GET /api/channels/{id}/work/threads/{thread_id}/session` 读取
    `entry_start..entry_end` 的会话 entries 进行回放；
  - 前端通过 `WorkExecutionPanel` 渲染只读面板（思考、工具调用/结果、文本），不提供输入框。
- 原始工具/思考日志只留在执行会话与执行记录视图，主时间线只承载对话与通知。线程 janitor
  不会自动归档带有 `work_execution` 元数据的执行记录。

## 工作状态事件

AutonomyAgent 的状态、目标、规则或计划变化通过低体积持久事件 `work.state.update` 提示
客户端：

```json
{ "autonomy_agent_id": "work_...", "revision": 12, "status": "active" }
```

- 事件进入现有 `channel_events` 同步/WS 机制，并做短窗口合并/限频、按 revision 去重，避免
  快速内部写入产生大量事件；事件不携带完整目标、计划或会话记录。
- 前端收到 `work.state.update` 后重新拉取 `GET /api/channels/{id}/work` 快照；断线重连通过
  `sync?since=` 补齐最新事件后同样重拉快照。执行记录与聊天继续使用
  `thread.create`/`thread.update`/`message.create`。

## 生命周期、清理策略与恢复

### 归档与删除

- **归档**（`PATCH /api/channels/{id} { "archived": true }`）：先停止并解绑/移除绑定的
  AutonomyAgent，再标记频道归档。清理范围包括：
  - 删除 AutonomyAgent 的共享状态文档、控制器 journal、三个角色会话文件与运行时句柄；
  - 保留频道、主时间线消息与执行记录 thread 元数据，供历史查看（`include_archived=1`）；
  - 由于角色会话文件已删除，已归档频道的执行记录**无法再回放会话过程**，只能查看
    `settings.work_execution` 元数据（摘要/状态/错误等）。
  - 已归档频道的 Agent 不会再被调度或唤醒；再次归档幂等。
- **删除**（`DELETE /api/channels/{id}`）：先以同样策略停止并清理绑定 Agent（状态/journal/
  角色会话文件），再删除频道；`channel_messages` 与 `threads` 随频道级联删除。对已归档、
  绑定已移除的频道删除仍可成功。
- **取消归档不会自动重建绑定**：归档移除了 Agent，后续 `GET /work` 会返回
  `work_binding_missing`，需要按后续变更规划重新创建/绑定；当前版本不存在静默新建路径。

### 重启恢复

进程启动时调用 `recover_work_channels`（在服务监听前完成一次恢复）：

- 非归档工作频道：按绑定加载 `AutonomyState`、控制器 journal 与三个角色会话；恢复频道
  `thinking_interval_secs` 对应的思考调度（保留已持久化的未来 `next_think_at`）；`active`
  且有目标时恢复调度队列。
- 执行记录校正：残留 `status = running` 的执行记录 thread 被校正为 `interrupted`，写入
  `finished_at`、`error = "execution interrupted by process restart"`，补齐 `entry_end` 并广播
  `thread.update`；控制器同时修复中断的执行会话/工具调用，避免保持运行态。
- 对话恢复：只有仍没有持久回复键 `work-reply:<id>` 的用户消息会清掉过期去重标记后重新
  投递；已回复消息与已处理事件不会重放。
- 归档频道：清理任何残留绑定 agent，校正残留 running 记录，但不会重建缺失绑定。
- 绑定缺失/重复/存储错误：记录结构化告警并跳过该频道，不静默新建第二个 agent。
- 保留的后台任务：服务启动后按需运行 `AutonomyController::start_scheduler`；重复执行恢复
  是幂等的。

## 前端工作台与统一右侧栏

所有频道（`chat` / `dm` / `group_dm` / `category` / `support` / `work`）共用同一套前端外壳：
左侧内容区按 `kind` 渲染，标题栏右侧统一提供「频道设置」齿轮按钮与右侧栏展开/收起按钮；
右侧栏共用可拖拽宽度与标签栏。固定标签不显示关闭按钮，动态标签（工单 / 线程 / 执行记录）
可关闭并在关闭后切换到相邻标签。宽度与展开状态在频道间保持一致（`channel.pane`）。

右侧栏默认状态：`support` 打开并激活「连接器」，`work` 打开并激活「工作台」，
`chat` / `dm` / `group_dm` / `category` 默认收起（路由带 `threadId` 时打开并激活对应动态
标签）。header 上的齿轮可随时打开并激活通用「频道设置」标签。

1. **通用「频道设置」标签**（`ChannelSettingsPanel`，取代原 `ChannelSettingsDialog` 弹窗）：
   - 所有频道均可打开。基础信息包含图标/图标颜色/名称/话题；频道所有者或管理员可编辑，
     普通成员只读（输入框 disabled）。
   - 成员列表与操作统一来自 `GET /api/channels/{id}/participants`，按 `channels.recipients`
     管理：owner 与 work 频道虚拟参与者 `agent:<channel_id>` 常驻且不可移除；owner/管理员
     可从工作区 identities 中选取未加入成员添加，或移除普通成员；普通成员只读无操作按钮。
   - 保存基础信息使用 `PATCH /api/channels/{id}`，成员增删使用 participants 接口；
     成功后刷新频道数据。
2. **support 专属标签**：固定标签依次为「频道设置」「连接器」「客服 Agent」（不可关闭），
   动态工单标签与线程标签可关闭。
   - 「连接器」只负责入站/出站邮箱绑定、创建、测试、解绑与刷新，沿用即时操作（无未保存 footer）。
   - 「客服 Agent」只负责 agent enabled、`system_prompt`、`tools`、`model`、`max_turns`，
     greeting / offline_message / locale，以及同一客户合并窗口 `thread_silence_minutes`；
     保存时分别调用 `patchChannelAgent` / `patchChannelAppearance` / `patchChannelSettings`。
   - 无权限用户整页只读；左侧保留工单状态筛选与新建测试工单入口。
3. **work 专属标签**：固定标签为「工作台」「频道设置」（工作台在前），点击执行记录或路由带
   `threadId` 时追加动态 `exec:<threadId>` 标签并可关闭。
   - 「工作台」标签（`WorkbenchView`）展示任务状态（active/paused/stopped）、目标（无目标时
     展示空态提示）、规则与计划摘要、下次思考时间、思考间隔（owner/管理员可编辑保存）、
     Start / Pause / Resume / Stop 控制按钮（仅 owner/管理员显示）、当前执行
     `current_execution` 提示与执行记录列表；不再包含参与者管理区块与设置按钮。
   - 「编辑目标/规则」提交时携带当前 `revision`；遇到 `revision_conflict` 提示并重新拉取快照。
   - 参与者管理统一在「频道设置」标签；普通成员只读，owner/管理员可增删普通成员。
   - 执行记录点击后在右侧栏打开只读 `WorkExecutionPanel`（动态 `exec` 标签）：显示 run_id、
     指令、摘要、错误、起止时间与 entry 区间；运行中通过 `/stream` +
     `/api/agent/{id}/state` 实时刷新，结束后回放区间并展示思考/工具/文本条目；关闭标签同步
     关闭路由。
4. **chat / dm / group_dm / category**：固定标签只有「频道设置」。
   - `chat` 点击消息开线程或路由带 `threadId` 时追加动态 `thread:<threadId>` 标签并显示
     线程面板（保留锁/归档、消息输入等）；关闭动态线程标签切换相邻标签。
   - `dm` / `group_dm` 保留消息时间线与输入框；`category` 保留原分组占位/空态；
     右侧栏均可展开/收起，header 始终提供设置按钮与展开按钮。
5. **主时间线聊天与权限空态**：主时间线复用现有消息列表与输入框，所有参与者看到同一时间线；
   暂停/停止状态仍可发言并收到 Agent 回复。普通成员隐藏控制/编辑入口；无目标、已暂停、
   无执行记录、绑定丢失/加载失败均有对应提示与重试入口；非参与者不会在频道列表看到 work
   频道。

## 范围与非目标

本变更不做：

- 新的任务表、运行表或独立调度器（状态/绑定复用 AutonomyAgent 持久状态，记录复用 threads）；
- 多 Agent 编队、工作流 DAG、任务依赖图或跨工作频道编排；
- 邮件/Webhook 等外部输入输出适配器（后续独立变更）；
- 成员与 Agent 的私密会话、执行记录内对话或人工干预；
- 执行记录的额外筛选/搜索与多目标。

## 结构化日志

工作频道相关日志覆盖创建/绑定、参与者增删、消息入队/回复、输出投递/失败、设置同步、状态
控制转换、事件发布、执行记录创建/结束、归档/删除/解绑与重启恢复/校正；携带 `channel_id`、
`agent_id`、`run_id`、`session_id`、`status`/`previous_status`、`event_type`、`revision`
等可用字段。日志不记录目标/规则正文、消息正文、prompt、会话 entries 或 token。
