# AutonomyAgent（三会话自主代理）

AutonomyAgent 是 ActForce 面向自主任务的运行时单元。它固定由三个独立的 QuickPI v3
JSONL 会话组成，共享一份持久化状态，并由控制器在角色之间路由结构化事件。本页说明其运行
模型、状态/权限、适配器与管理契约、生命周期、护栏、存储位置、日志与依赖。

## 三个角色会话

每个 AutonomyAgent 拥有独立 `agent_id` 与三个不同 session id 的会话（各自独立
transcript、上下文与运行槽）：

- **交互会话（interaction）**：接收用户/外部输入，负责回应、确认需求、记录规则与摘要。
  默认只有只读工具与 autonomy 工具（`autonomy_state_read`、`autonomy_state_update`、
  `autonomy_request_notification`、`autonomy_control`），没有 `bash`/`edit`/`write`/
  `codemode`/subagent 等重工具。即使思考或执行正在运行，交互也会独立及时响应。
- **思考会话（thinking）**：仅在存在目标且收到事件或定时唤醒时运行；负责阅读精简状态、
  只读探索、更新 `plan`、通过 `execution.directive` 下达执行指令、通过
  `autonomy_request_notification` 请求对外通知。工具限于只读 + autonomy 状态/通知工具，
  不能直接执行重操作或对外发消息。
- **执行会话（execution）**：只接受控制器/思考会话的执行指令与运行中调整；拥有完整工作
  工具与 subagent 工具（`Agent`、`get_subagent_result`、`get_subagent_results`、
  `stop_subagent`、`resume`），可在一个执行 turn 内并行启动多个后台 subagent，再用
  `get_subagent_results(wait:"all")` 批量收集结果。执行会话不直接对外回复、不能修改
  `goal`/`rules`，也不具备 `autonomy_control`。每个 AutonomyAgent 默认只有一个执行会话，
  同一时刻最多一个主动执行 turn；并行交给 subagent。

三个会话都只看到精简共享状态与触发事件，不互相读取原始 transcript；完整记录各自留在
session 文件中。

## 共享状态与版本/权限

状态持久化为单一文档（camelCase JSON），主要字段：

| 字段 | 说明 | 有权写入者 |
|---|---|---|
| `agentId` | 代理标识 | 控制器 |
| `status` | `active` / `paused` / `stopped` | 控制器 |
| `goal` | 任务目标；为空时思考会话保持空闲 | 交互（工具/API 经控制器） |
| `rules` | 用户规则/约束列表 | 交互（工具/API 经控制器） |
| `interactionSummary` | 最近交互摘要 | 交互 |
| `plan` | 计划/任务列表 | 思考 |
| `execution.directive` | 最近执行指令 | 思考 |
| `execution.status` / `result` / `error` / `blocked` / `blockedReason` / `attempts` | 执行结算摘要 | 执行 |
| `sessions` | `{interaction, thinking, execution}` 三个 session id | 控制器 |
| `nextThinkAt` / `lastActivityAt` | 思考调度与最近活动时间 | 控制器 |
| `revision` / `updatedAt` | 乐观版本与更新时间 | 每次写入递增/刷新 |

- 所有写入经控制器/状态存储串行化，使用 `revision` 乐观并发；冲突自动重读重试有上限。
- 角色只能写自己域内字段；越权更新在状态层直接拒绝，状态保持不变（工具返回错误）。
- 清空 `goal` 会清空思考队列与 `nextThinkAt`；无目标时思考不自动唤醒。

## 事件路由与输入/输出适配器

控制器统一处理结构化事件（均带幂等 `eventId`）：

| 事件 | 路由与行为 |
|---|---|
| `input.message` | 外部输入经输入适配器规范化后只进入交互会话 |
| `requirement.updated` | 交互写入目标/规则/摘要后唤醒思考 |
| `plan.updated` | 思考更新计划，仅记录不打断执行 |
| `execution.directive` | 思考下发指令唤醒执行；执行运行中按 follow-up/steer 投递 |
| `execution.result` | 执行结算结果/失败/阻塞后写状态并唤醒思考 |
| `thinking.timer` | 定时唤醒思考（仅 active 且有目标） |
| `notification.requested` | 思考/执行请求通知，路由交互会话生成对外消息 |
| `control.pause` / `control.resume` / `control.stop` | 生命周期控制 |

- 每个角色独立单飞（同一时刻最多一个 turn），队列在短窗口内合并事件；执行运行中追加
  指令走 follow-up/steer 而不开第二个执行 turn。
- `InputAdapter` 只做协议转换，输出规范化 `AutonomyInput`（`messageId` 必填，作为
  `(agentId, messageId)` 幂等键）；原始外部输入不会进入思考/执行会话。
- `OutputAdapter` 接收 `OutboundMessage`（`kind=reply|notification`，reply 关联
  `inReplyTo` = 输入 `messageId`）；仅在交互 turn 成功后发送，不直接暴露给思考/执行角色。
- 去重集合、待处理队列与失败计数保存在独立控制器 journal，重启后恢复，不进入角色共享
  状态。

## 管理接口契约

当前阶段只提供 Rust/serde 契约类型（`actforce_core::autonomy::contract`）与控制器只读
视图方法，暂不挂载 HTTP 路由。约定 JSON camelCase，错误响应为
`{ "code", "message", "details"? }`。

| 操作 | 契约类型 / 方法 | 说明 |
|---|---|---|
| 创建 | `CreateAutonomyAgentRequest` / `CreateAutonomyAgentResponse` | `agentId`（可别名 `id`）、`cwd`、`model`、`thinkingLevel`（别名 `thinking`）、可选分角色思考等级、初始 `goal`/`rules` |
| 查看状态 | `AutonomyManagementView` / `AutonomyController::management_view(agent_id)` | 返回状态、目标/规则/计划/交互摘要、最近执行摘要 (`execution`)、三个 session id (`sessions`)、只读会话记录引用 (`sessionRecords`)、角色运行/排队/连续失败摘要、时间戳与 `revision` |
| 设置目标/规则 | `UpdateAutonomyRequirementsRequest` / `UpdateAutonomyRequirementsResponse` | `goal` / `rules` / `interactionSummary`，可选 `expectedRevision` |
| 暂停/恢复/停止 | `ControlAutonomyAgentRequest` / `ControlAutonomyAgentResponse` | `action`: `pause`/`resume`/`stop`，`stopSubagents` 默认 true |
| 发送输入 | `SendAutonomyInputRequest`（即 `AutonomyInput`） / `SendAutonomyInputResponse` | 规范化输入；重复 `messageId` 返回 `duplicate=true` 且不重复排队 |
| 读取会话记录 | `AutonomySessionRecordsQuery` / `AutonomySessionRecordsResponse` | 按角色返回 `sessionId`、`path`、只读 `recordLocator` 与分页 entries；不暴露内部控制器 journal |
| 错误响应 | `AutonomyManagementErrorResponse` | `autonomy_agent_not_found`、`invalid_argument`、`revision_conflict` 等 |

`management_view` 是只读便捷入口，可在未挂 HTTP 时用于运维/测试检查。`sessionRecords`
仅包含三个角色 v3 会话文件的只读引用（session id + path/locator），不包含
`*.controller.json`。

## 生命周期、恢复与护栏

- 状态机：`active` / `paused` / `stopped`。
  - `paused`：停止思考定时器与新指令，交互仍可响应并记录需求；队列和状态保留。
  - `stopped`：取消思考调度，清理定时唤醒，abort 当前执行并默认停止其未完成 subagent，
    结算执行状态为失败；交互仍可查询/对话。
  - `resume`：恢复 active，重新确保调度并按序排空保留队列，不重派已处理事件。
- 重启恢复：`load_agent` / `recover_agent` 读取共享状态、三个 session 与控制器 journal，
  修复中断工具调用，将运行中但已中断的执行结算为失败并唤醒思考，恢复待处理队列与调度；
  已处理事件/已接受消息 id 幂等恢复。
- 无目标空闲：`goal` 为空时思考不因定时器自动运行。
- 防自循环/退避：每次思考结束才安排下一次 `nextThinkAt`（最小/最大间隔与指数退避），
  没有事件或定时器不会自触发；事件合并短窗口，队列有容量上限（溢出丢最旧并告警）。
- 预算/失败护栏：连续失败达到阈值可自动暂停并通知交互会话；执行结算失败/阻塞会累计失败
  计数，成功清零。

## 存储位置

```text
<ACTFORCE_DATA_ROOT>/autonomy/agents/<agent_id>.json             共享状态（AutonomyState）
<ACTFORCE_DATA_ROOT>/autonomy/agents/<agent_id>.controller.json  控制器 journal（内部）
<ACTFORCE_DATA_ROOT>/agent/sessions/<encoded-cwd>/<...>.jsonl    三个角色 v3 会话文件
```

- 状态与 journal 写入使用同目录临时文件 + 原子 rename；`agent_id` 仅允许
  `[A-Za-z0-9_-]` 防路径穿越。
- 角色会话仍是标准 v3 JSONL（含隐藏 `actforce:autonomy-role` 与 `actforce:tool-selection`
  entry），因此可沿用现有会话读取/修复/上下文投影能力。
- 子代理会话位于同一 sessions 目录，父会话指向对应执行会话。

## 结构化日志与可观测

`autonomy/` 的 tracing 日志包含结构化字段（按场景提供）：`agent_id`、`role`、
`session_id`、`event_type`、`event_id`、`status`、`error`，覆盖创建/加载恢复、事件路由与
去重、角色 turn 开始/结束/失败、状态转换（pause/resume/stop）、执行结算、输入接收、
通知/回复投递、思考调度与退避、连续失败自动暂停、停止清理与子代理终止。

- 日志只记录标识、状态、计数与截断后的技术错误，不记录完整用户输入、`goal`/`rules`
  正文、prompt、模型输出或其他敏感内容。
- 会话 transcript 保存在各自 v3 JSONL 文件；管理视图只给只读引用，控制器 journal 不对外
  暴露。

## 依赖与验证

- 执行会话依赖前置变更 `add-subagent-coordination` 已落地能力：`get_subagent_results`
  批量等待、子代理终态事件与 `wake_parent` 唤醒。E2E 测试验证了执行工具可见性、执行 turn
  内并行启动多个后台 subagent 并批量收集结果，以及终态事件回投执行会话并被确认。
- 端到端测试矩阵覆盖：外部输入 → 交互写入需求并回复 → 需求唤醒思考写计划/指令 →
  执行并行调用 subagent 并批量收集结果 → 执行结果唤醒思考 → 思考请求通知 → 交互生成
  对外通知；同时验证 messageId 幂等、三个会话隔离、工具边界、最终状态与无重复投递。
- 校验：`openspec validate add-autonomy-agent --strict`。
