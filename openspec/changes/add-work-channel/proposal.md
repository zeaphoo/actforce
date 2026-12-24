# Proposal

## Why

之前讨论的主动工作频道把任务、调度、执行记录都做在频道层，存在两个问题：一旦要用到
「持续思考 + 即时对话 + 并行执行」就必须在频道里重造 agent 调度；而频道本身其实只需要
负责对话入口、控制与展示。

`add-autonomy-agent` 已经把自主能力收敛成通用的 AutonomyAgent（交互会话 / 思考会话 /
执行会话 + 共享状态），`add-subagent-coordination` 已经补上执行会话调用多个子 agent 的
批量轮询与终态事件。现在频道层应该只是它的一层**薄适配 + 界面**，而不是另一套任务系统。

## What Changes

- 新增频道类型 `kind = "work"`（主动工作频道），每个 `work` 频道与一个 AutonomyAgent
  **1:1 绑定**；频道本身不保存任务定义/执行实例，任务状态统一在 `AutonomyState`。
- **参与者与多人协作**：工作频道维护参与者集合，创建时默认 = 创建人（owner）+ 绑定的
  Agent；owner/管理员可添加/移除其他工作区成员。所有参与者共享主时间线与同一个交互会话；
  参与者可聊天、查看状态与执行记录，修改目标/规则/启停/设置/成员管理与归档限 owner/管理员，
  非参与者不可见；频道列表与所有读数按参与者过滤，移除成员后权限实时失效。
- **主时间线 = 对话**：频道的 `channel_messages` 只承载用户与交互会话的聊天；用户消息经输入
  适配器进入交互会话，交互会话的回复写成 agent 消息回到频道；暂停/停止状态下聊天仍可用。
- **执行记录 = 只读 thread**：AutonomyAgent 每次执行（ExecutionSession 的一次运行）在频道内
  创建一个只读 thread，`threads.settings` 存运行元数据（`run_id` / `session_id` / 状态 /
  摘要）；打开 thread 复用现有会话组件显示执行会话的实时/回放过程；当前执行高亮可见。
- **控制与状态面**：新增 `GET/PATCH /api/channels/{id}/work` 与
  `POST /api/channels/{id}/work/{start|pause|resume|stop}`；读取/修改目标、规则、计划摘要、
  状态与当前执行；调度间隔放在频道 `settings`（`WorkSettings.thinking_interval_secs`）。
- **事件**：复用现有频道消息/线程/同步/WS；新增低体积 `work.state.update` 事件提示客户端
  重新拉取 `GET /work` 快照；执行实时过程复用现有 `agent:<session_id>` 流。
- **权限与角色边界**：参与者（默认创建人 + agent，可添加多人）可见、可聊天；目标/规则/
  启停/成员管理修改限频道 owner/管理员（对话中由 agent 工具修改时按触发消息身份鉴权）；
  交互/思考/执行会话的工具边界由 AutonomyAgent 保证，执行会话不直接回复频道，原始日志
  不进主时间线。
- **不新增**：不新增 `work_tasks` / `work_runs` 表或迁移；复用 channels、threads、
  channel_messages、channel_events、v3 sessions 与既有前端会话展示能力。
- 本次仅写设计，不含实现代码；工作接口、适配器与前端列入后续任务。

## Capabilities

### New Capabilities

- `work-channel`: 主动工作频道的类型能力、AutonomyAgent 绑定、对话桥接、控制面、执行记录
  thread、状态同步、权限与生命周期契约。

### Modified Capabilities

<!-- 无：复用既有频道/消息/线程/同步契约与 add-autonomy-agent / add-subagent-coordination 能力。 -->

## Impact

- **后端**：未来新增 `channels/work/` 适配模块（对话适配器、控制路由、状态/事件投影），
  调用 `AutonomyController`；`channels/kinds.rs` 增加 `Work` kind、`WorkSettings`、
  `Presentation::Workbench`；`channels/mod.rs` 注册路由；无表结构迁移（绑定与运行态由
  AutonomyAgent 状态持有；thread 元数据复用 `threads.settings`）。
- **依赖**：`add-autonomy-agent`（核心）、`add-subagent-coordination`（执行会话）。
- **接口**：复用既有 `/api/channels/*`、`/api/threads/*`、频道 WS、session/stream；
  新增少量 `/api/channels/{id}/work*` 控制与快照接口及参与者管理接口
  `/api/channels/{id}/participants`。
- **前端**：未来在现有频道视图增加 `presentation = workbench` 渲染：主时间线聊天、
  目标/规则/计划/状态头、启停按钮、执行记录列表（thread 容器 + 既有会话实时组件）。
  本次不实现。
- **非目标**：多 AutonomyAgent 编排、任务依赖图、外部邮件/Webhook 输入适配器（本变更先把
  频道会话作为输入/输出适配器；其他输入源由 `add-autonomy-agent` 的适配器接口后续接入）、
  独立任务/运行表、可写执行记录 thread、跨频道工作流。
