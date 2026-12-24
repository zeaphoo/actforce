# Design

## Context

- `add-autonomy-agent`：一个 `AutonomyAgent` 包含三个独立 QuickPI runtime/session——
  交互会话（响应用户/外部消息）、思考会话（按目标主动思考探索与规划）、执行会话（执行任务、
  可调用多个 subagent），共享持久 `AutonomyState`（goal/rules/plan/execution/status/sessions
  /revision 等），由 `AutonomyController` 路由事件。
- `add-subagent-coordination`：执行会话调用多个 subagent 时支持批量轮询和终态事件。
- 平台已有频道模型：`channels`、`channel_messages`、`threads`、`channel_events`、WS/sync、
  已读未读、权限与设置分节；v3 session 有会话快照与 `/stream` 实时流。
- 术语边界：`AutonomyAgent` 内部继续使用 session/角色；本变更只是在现有频道容器上做
  UI/适配层，不把 channel/thread 概念反向带入 AutonomyAgent。

## Goals / Non-Goals

**Goals**

- 主动工作频道 = AutonomyAgent 的对话入口 + 控制面板 + 执行记录展示，逻辑尽量薄。
- 聊天、目标/规则修改、主动思考和执行并行互不阻塞；停止任务仍能对话。
- 执行记录可看历史与当前进行中的完整过程，复用现有会话实时/回放能力。
- 支持多参与者：创建时默认 = 创建人（owner）+ Agent，可添加/移除人类成员；共享同一对话入口。
- 不引入任务/运行表，不重复实现调度器；保持现有频道能力/权限/事件/同步机制。

**Non-Goals**

- 不实现 AutonomyAgent 内部逻辑（由 `add-autonomy-agent` 负责）。
- 不实现执行会话逻辑或子 agent 协调（由 `add-subagent-coordination` 负责）。
- 不做外部输入源（邮件等）接入、工作流 DAG、多个 AutonomyAgent 编排。
- 不让用户在只读执行记录里对话/干预；所有对话在主时间线。
- 不新增数据库表/迁移（绑定与运行态在 AutonomyAgent 状态中，thread 元数据在 `settings`）。

## 1. 模型与绑定

```text
频道（kind = "work", presentation = "workbench"）
  │ 1:1 绑定
  ▼
AutonomyAgent
  ├─ 交互会话  ←→ 频道主时间线（channel_messages，用户 ↔ agent 对话）
  ├─ 思考会话  （内部；计划/状态摘要投影到工作面板）
  ├─ 执行会话  ── 每次运行 → 一个只读 thread（执行记录）+ 会话实时/回放
  └─ AutonomyState（goal / rules / plan / status / next_think_at / execution ...）
```

- 绑定关系：`AutonomyAgent` 记录保存唯一 `channel_id`（或等价索引），频道通过
  `GET /api/channels/{id}/work` 找到对应的 `autonomy_agent_id`；一个频道只绑定一个
  AutonomyAgent，一个 AutonomyAgent 只服务一个工作频道（本变更范围内）。
- 频道配置沿用既有分节：
  - `channels.agent`：共享默认配置（`system_prompt` 工作原则、`tools`、`model`、
    `max_turns`），创建 AutonomyAgent 三个角色会话时作为默认值，角色差异由控制器收紧
    （交互无重工具、思考只读/探索、执行完整工具）；
  - `channels.settings` 新增 kind 专属 `WorkSettings { thinking_interval_secs }`（主动思考
    间隔，带最小值/上限校验；实际下一次时间仍由 `AutonomyState.next_think_at` 控制）；
  - 目标/规则/计划/状态/启停**不放** `channels.settings`，统一在 `AutonomyState`，避免双写。
- 创建 `work` 频道时（同一流程）创建并绑定 AutonomyAgent（状态默认 `stopped` 或 `paused`，
  `goal` 为空；设置目标后由用户点开始/设置目标 API 启动）；删除/归档频道时停止并解绑。

### 1.1 参与者模型（默认创建人 + Agent，可添加多人）

- **参与者类型**：
  - `owner`：创建人（唯一人类所有者，创建时自动加入）；
  - `member`：由 owner 或工作区管理员添加的其他人类成员；
  - `agent`：绑定的 AutonomyAgent 的对外身份 `agent:<channel_id>`，作为常驻虚拟参与者展示，
    不写入 `user_identities`，不能移除；它承载交互/思考/执行对外的统一 agent 身份。
- **默认**：创建工作频道时参与者恰好为 `{创建人(owner), agent}`，不自动把工作区其他成员
  加入；其他人需要被显式添加。
- **成员管理**：
  - `GET /api/channels/{id}/participants`（参与者可见）：列出 owner、member、agent；
  - `POST /api/channels/{id}/participants {identity_id}` / `DELETE .../{identity_id}`
    （限 owner 或工作区管理员）：添加/移除人类参与者；重复添加幂等，不能移除 owner，
    不能移除 agent。
  - 被移除成员立即失去频道读取、发言、`/work` 快照与执行记录访问；WS 后续事件不再推送；
    重新添加后恢复访问（历史读取按频道可见性恢复）。
- **可见性（按参与者，不是工作区全员）**：
  - 工作频道及其消息、`/work` 快照、thread 列表/详情、执行记录与会话查看 MUST 仅对参与者
    （及沿用平台管理权限的工作区管理员）可见；非参与者按既有可见性约定返回 404/403；
  - `GET /api/channels` 仅返回当前身份参与的工作频道；
  - 通过现有 `ChannelVisibility` / `ThreadVisibility` 扩展点实现参与者判定（thread 继承
    频道可见性），读取路径与 WS/sync 过滤统一生效，不在频道层另造权限系统；
  - 权限检查实时生效，WS 连接上的推送与后续请求都必须重新校验。
- **多人对话**：所有参与者共享**同一个**主时间线与**同一个交互会话**（不为每个成员创建
  单独交互会话）；人类参与者消息带发送者身份/名称进入输入适配器，同一时间窗的多条消息
  可合并/按序排队，按消息 id 幂等；Agent 回复对全体参与者可见。v1 不提供成员与 Agent 的
  私密对话；执行记录对全部参与者只读可见。
- **权限矩阵**：
  - 聊天、读取历史/状态/计划/执行记录：全部参与者（人类成员）；
  - 修改目标/规则、启停/暂停、修改间隔/设置、成员管理、归档/删除：owner 或工作区管理员；
  - 对话中通过交互会话工具改配置：必须按触发消息的发送者身份校验（仅 owner/管理员可生效），
    非授权成员只能聊天，Agent 应拒绝修改并说明。
- 参与者集合持久化复用/扩展现有频道成员能力（如现有频道字段或轻量关系），不新增任务/运行
  表；删除频道时成员关系随频道清理。

## 2. 主时间线：对话适配器

- **输入适配器**（channel → interaction）：
  - 仅当前参与者发出的 `sender_kind = 'user'` 新消息触发交互会话；`agent` / `system` 消息
    不触发（防环）；
  - 消息（含发送者身份/显示名、文本/附件摘要、消息 id）作为 `input.message` 事件交给
    `AutonomyController` 路由到**同一个**交互会话；多个参与者的消息按顺序/批次排队、按消息 id
    幂等，不按用户拆分会话；交互运行中按排队/follow-up 处理，不阻塞频道消息写入与其他角色。
  - 实现可用消息提交后通知 + 持久游标（按 `channel_messages` / `channel_events` 游标）
    保证重启后不漏不重；重复投递按消息 id 去重。
- **输出适配器**（interaction → channel）：
  - 交互会话产出的对外回复封装为 agent 消息写入频道（对所有参与者可见）：
    `sender_kind = agent`、`sender_id = agent:<channel_id>`、`sender_name` 取自外观/Agent 名称，
    `client_msg_id = work-reply:<源消息 id>`（幂等），写入即走现有 `message.create` 事件与 WS；
    多成员场景回复应标明针对的发言/需求（或由交互会话合并回应）。
  - 思考/执行会话不直接写频道消息；它们只能通过 `notification.requested` 请求交互会话
    生成对外文案，再由输出适配器发出。
  - 交互会话在 `paused` / `stopped` 期间依然可响应聊天（只记录需求/回答状态，不强行驱动
    思考或执行）；在运行中对话与思考/执行并行互不阻塞。
- 角色权限：交互会话默认不授予 bash/edit/write 等重工具；只读共享状态/摘要与少量控制查询。
  对话中修改目标/规则时，工具以源消息发送者身份鉴权（频道 owner/管理员才允许改配置）；
  非授权用户只能聊天。

## 3. 状态与控制面

- **读取快照**：`GET /api/channels/{id}/work` 返回由 AutonomyState 投影的视图：
  ```jsonc
  {
    "autonomy_agent_id": "aa_...",
    "status": "active|paused|stopped",
    "goal": "...",
    "rules": ["..."],
    "plan": { ... },                     // 思考会话产出的任务计划/进度摘要
    "thinking_interval_secs": 300,
    "next_think_at": "...",
    "current_execution": {               // 正在进行时才有/可为 null
      "run_id": "...", "thread_id": "...", "status": "running",
      "started_at": "...", "session_id": "..."
    },
    "revision": 12,
    "updated_at": "..."
  }
  ```
  只返回摘要，不返回三个完整 transcript（完整记录走会话/thread 查看）。
- **控制**（限频道 owner/管理员）：
  - `PATCH /api/channels/{id}/work` 修改 `goal` / `rules`（乐观版本校验或顺序合并；
    写入 `AutonomyState` 并唤醒思考会话）；
  - `POST /api/channels/{id}/work/start`：设 `active`，有目标时立即/按计划唤醒思考；
  - `POST /api/channels/{id}/work/pause`：暂停主动思考与新执行指令，聊天仍可用；
  - `POST /api/channels/{id}/work/resume`：恢复 `active`；
  - `POST /api/channels/{id}/work/stop`：取消思考调度、中止当前执行与其未完成 subagent；
  - `thinking_interval_secs` 通过现有 `PATCH /api/channels/{id}/settings` 修改，并同步到
    AutonomyController 的思考调度；非法值 400 `invalid_settings`。
- **事件**：状态/计划/目标变化产生低体积持久事件 `work.state.update`
  （`channel_events` 中可同步，`data: { autonomy_agent_id, revision, status }`），客户端收到后
  重新拉取 `GET /work` 快照；具体字段以快照为准。执行记录 thread 的创建/状态变化走现有
  `thread.create` / `thread.update`；聊天走 `message.create`。不新增独立同步协议。

## 4. 执行记录：只读 thread

AutonomyAgent 执行会话的一次运行对应频道内一条 thread（执行记录），复用现有 thread：
- 创建：执行会话开始一次运行（拿到 `run_id`）时，控制器在该频道创建 thread：
  - `name` = 可读摘要（如 `执行 #N · <目标片段>` 或 `<指令摘要>`）；
  - `root_message_id = null`（现有 thread 已支持无根消息）；
  - `is_private = false`；
  - `locked = true`（用户不在此 thread 发消息；对话只在主时间线）；
  - `settings` 写入只读元数据：
    ```jsonc
    {
      "work_execution": {
        "run_id": "...",
        "autonomy_agent_id": "...",
        "session_id": "<execution_session_id>",
        "role": "execution",
        "status": "running|succeeded|failed|aborted|interrupted",
        "started_at": "...", "finished_at": "...",
        "directive": "执行指令摘要",
        "summary": "最终结果摘要（结束后）",
        "error": null
      }
    }
    ```
  - 运行结束时更新 `settings`（触发 `thread.update`）；可写入一条 agent/system 摘要消息
    到该 thread，便于列表与历史阅读（非必须；实时/完整过程仍来自执行会话）。
- **查看过程**：
  - 打开 thread 时前端读取 `settings.work_execution.session_id` 与 `run_id`；
  - 运行中：复用现有 `/stream` 的 `agent:<execution_session_id>` 与
    `/api/agent/{session_id}/state` 展示实时过程，并通过 run marker 定位本次运行的记录区间
    （AutonomyAgent 在执行会话追加 run 起止隐藏标记，或由控制器提供区间元数据）；
  - 已结束：读执行会话的历史记录回放本次区间；完整日志留在会话文件，频道主时间线不被
    原始工具输出污染。
  - 当前正在进行的执行 = `GET /work` 的 `current_execution` / 状态为 `running` 的执行记录
    thread，频道界面置顶高亮。
- 列表：`GET /api/channels/{id}/threads` 即执行记录列表（可按 `settings.work_execution`
  识别）；历史支持 `include_archived`。执行记录 thread 不允许用户在内部发消息/手工建新
  thread（工作频道关闭手工建 thread）；自动归档策略应保留记录（延迟归档或跳过该标记）。
- 现有 `threads.settings` 校验允许任意对象；需要保护 `work_execution` 内部键不被普通
  thread PATCH 覆盖（工作频道限制该接口修改内部元数据）。

## 5. 生命周期与恢复

- **状态映射**：`AutonomyState.status` ↔ 工作频道会话控制；`active` 时思考会话按目标与
  `next_think_at` 主动工作；`paused` 停止主动思考/新执行，聊天与状态查询可用；`stopped`
  同时中止执行和未完成 subagent。
- **没有目标**：`goal` 为空时即使 `active`，思考会话保持空闲、不烧 token；设置目标后唤醒
  思考；执行无指令时 idle。
- **多条指令排队**：执行会话单飞；思考会话产生的连续指令按 AutonomyAgent 约定排队/合并，
  不并行多个执行。用户聊天与执行/思考可同时进行。
- **重启恢复**：进程重启后按频道绑定加载 AutonomyState 与三个 session；执行会话正在运行
  的中断状态按现有 `read_session_repairing_interruptions` 修复/标记；执行记录 thread 的
  `running` 状态校正为 `interrupted`（或按恢复结果更新）；重新调度未到期的思考唤醒，
  对话游标/已处理消息不重复触发。
- **归档/删除频道**：先停止 AutonomyAgent（取消调度、abort 执行）再归档/删除；记录 thread
  随频道级联删除；会话文件清理/保留按统一保留策略（后续实现时确定）。归档频道不自动唤醒。
- **解绑/重建**：一个频道不重复创建第二个 AutonomyAgent；若绑定丢失，`GET /work` 报明确错误
  而不是静默新建。

## 6. 权限与边界

- 参与者可见性：工作频道、聊天、`/work` 快照、thread 列表/详情、执行记录与会话查看按
  **参与者集合**可见（默认创建人 + Agent，可添加人类成员；工作区管理员沿用既有管理权限）；
  非参与者不可见，频道列表按参与者过滤；移除成员后实时失效（含 WS 推送与后续请求）。
- 成员管理：owner 或工作区管理员可添加/移除人类成员；Agent 是常驻虚拟参与者不可移除；
  owner 不可被移除；成员变更不需要重启，实时生效。
- 修改目标/规则/启停/间隔、归档删除：限频道 owner 或工作区管理员（沿用现有
  `require_owner_or_admin`）；聊天中由交互会话触发的配置变更必须按源消息发送者身份鉴权，
  不能仅凭模型请求；普通参与者成员只能聊天与查看。
- Agent 身份：agent 消息统一 `sender_kind = agent`、`sender_id = agent:<channel_id>`；
  交互/思考/执行共享这一对外身份，但只有交互会话能对外产出消息。Agent 作为参与者展示，
  不写入 `user_identities`，不能通过人类身份 API 登录。
- 权限边界：执行会话不直接写频道消息、不改 goal/rules；思考会话不直接改执行会话上下文或
  对外发消息；成员不能通过 thread 内消息干预执行；原工具权限/模型配置来自频道 `agent`
  分节与 AutonomyAgent 角色策略。
- 多人对话：不按成员拆交互会话；不对执行记录提供成员私有视图；成员历史可见性随频道
  参与者状态统一管理。

## 7. 复用与实现落点

- 复用：`channels` / `channel_messages` / `threads` / `channel_events` / WS & sync / 已读未读 /
  设置分节 / session API & `/stream` / 现有前端会话展示组件。
- `channels/kinds.rs`：`ChannelKind::Work`，能力 `channel_messages = Allowed`、
  `threads = [Public]`（仅由控制器创建记录）、`presentation = Workbench`、
  `sections = [Settings, Agent]`；`WorkSettings { thinking_interval_secs }` 校验。
- 新增 `channels/work/`：
  - `adapter.rs`：频道消息 ↔ 交互会话的双向适配（幂等、游标、agent 消息、防环、多发送者）；
  - `routes.rs`：`/work` 快照、`PATCH /work`、`start|pause|resume|stop`；参与者管理
    `GET/POST/DELETE /api/channels/{id}/participants`；
  - `records.rs`：执行运行 → thread 创建/更新/摘要、run 区间解析（调用 AutonomyController 事件）；
  - `state.rs`：AutonomyState 投影到快照、`work.state.update` 事件广播；
  - 可见性：实现参与者版 `ChannelVisibility`（继承到 thread/session 查看），在频道列表、消息、
    `/work`、thread 与实时推送统一生效；参与者集合持久化选择现有频道字段或轻量关系。
- 控制器/引擎不感知频道：AutonomyAgent 只暴露状态、事件订阅、角色输入与环境式适配器接口；
  频道模块是实现这些接口的一个输入/输出适配器与展示层。
- 无数据库迁移；thread 元数据在 `threads.settings`，绑定/状态在 AutonomyAgent 状态存储
  （`add-autonomy-agent` 决定其表/文档形态）；新增事件类型仅作频道提示，不影响同步协议。

## Risks / Trade-offs

- **thread 作为只读记录容器**：为复用列表/路由需用 `threads` 行承载元数据；必须过滤掉用户
  手工建 thread/在记录内发消息的入口，并保护内部 `settings` 键。
- **执行会话长生命周期**：多个执行运行共用同一个执行会话文件，查看单次运行需稳定 run 区间
  标记；最终记录 thread 只展示区间。
- **频道/控制器状态双写风险**：目标/规则/状态只在 AutonomyState 存；频道侧只存展示配置
  （thinking 间隔）与绑定，避免两边漂移。
- **对话与执行并行**：交互会话独立响应可能读到稍旧的摘要，设计接受 SUMMARY 级一致性而不是
  让对话等待执行；需要时交互可请求思考/执行刷新摘要。
- **事件量**：`work.state.update` 应在变化时合并/限频，只带 revision/状态，具体数据走快照。
- **无目标空闲**：避免 active 但无目标时仍定时唤醒思考；调度器必须先检查 goal。
- **多参与者与可见性**：参与者集合变更后需实时收回/授予访问（含已建立的 WS 订阅、同步与
  执行会话查看）；同一交互会话面对多人输入需带发送者上下文与批处理，避免把不同成员的需求
  混在一起误归属；非参与者读取必须按不可见处理，不能泄露频道/执行记录与会话 id。
