# Proposal

## Why

QuickPI 已经能把多个背景 subagent 并行跑起来（`Agent` 工具 + `run_in_background` +
`HarnessToolExecution::Parallel` + 并发信号量），但父会话跟进它们的方式还不完整：

- **只能逐个查**：`get_subagent_result(agent_id, wait, wait_timeout)` 一次只接受一个
  子 session id；没有 `agent_ids[]`、没有 `wait_any`/批量 wait，多个后台任务时只能
  逐个阻塞或逐个轮询；
- **等待靠轮询**：`wait_for_terminal` / `get_subagent_result` 内部是 25ms/50ms 的
  状态 sleep-loop，缺少事件/条件通知原语；
- **完成不唤醒父会话**：`SubagentController::finish` 只是把
  `actforce:subagent-notification` 写进父 session，并写子 session 的 status/result；
  父会话空闲时不会被唤醒处理结果，正在运行时也不会自动把结果送进下一轮，
  后台子任务完成后父 agent 只能等用户再次触发或自己碰巧还在轮询；
- **没有重启后的待处理语义**：通知只是 transcript 里的历史消息，没有「未处理/已处理」
  与重放恢复约定；
- 对正在设计的自主 Agent / 主干-子任务模型来说，这会导致父会话要么反复轮询烧 token，
  要么子任务完成后无人跟进。

需要把「批量轮询」和「事件驱动」作为同一套 subagent 协作原语同时提供：
慢路径用批量查询/等待，主动路径用终态事件持久化 + 父会话唤醒。

## What Changes

- **`SubagentController` 的先生成源**：`start` / `resume` 每次执行生成唯一 `run_id`；
  终态转换在同一处发出一次通知与一次事件，并提供不靠 sleep-loop 的等待原语
  （`Notify`/条件变量 + 快照复查），批量 waiter 与事件订阅都基于它。
- **批量轮询工具**：新增 `get_subagent_results` 工具：
  - `agent_ids?: string[]`，省略/空数组 = 当前父会话的全部子 agent（含已结束的持久子 session）；
  - `wait?: "none" | "any" | "all"`，默认 `none`；`wait_timeout` 秒，等待时默认 30 秒；
  - 返回每个子 agent 的 `status`、`terminal`、`run_id`、描述、结果摘要/错误；
  - 校验「必须是当前父会话的子会话」；不改变现有 `get_subagent_result` 工具契约；
  - 内部使用事件等待与快照复查，避免轮询和漏唤醒。
- **终态事件持久化**：背景子 agent 结束时，除了保留现有的子 session 状态/结果和父 session
  可见通知，还在父 session JSONL 追加隐藏控制面 custom entry（`actforce:subagent-event`）
  与消费确认（`actforce:subagent-event-ack`）；事件带稳定 `event_id`、`run_id`、
  `child_session_id`、终态、描述、有界摘要、错误、创建时间、是否请求唤醒。
  控制面 entry 不进入模型上下文、不显示在聊天 transcript。
- **父会话事件唤醒**：
  - `Agent` 工具新增可选 `wake_parent`；`run_in_background = true` 时默认 `true`，
    前景调用不产生唤醒；
  - 父会话空闲：由事件驱动发起一次新 prompt（合并短窗口内的多个事件）；
  - 父会话正在运行：以 `followUp` 投递（默认不 `steer` 打断当前工具/轮次）；
  - 信封文本包含 `event_id`、子会话 id、`run_id`、状态、描述、摘要与
    「用 `get_subagent_results` 查看完整结果」提示；
  - 唤醒按父会话单飞、事件批处理/去重/有界；父会话被停止/唤醒开关关闭时事件保持 pending；
  - 消费确认只在事件信封真正落入父会话 transcript 后写入；若 abort/清空队列导致未消费，
    事件保持 pending，在父会话恢复/再次空闲时重投；
  - 进程重启/父会话重新打开时扫描未 ack 的 pending 事件并续投；投递语义为至少一次，
    同一事件复用同一 `event_id` 供去重。
- **兼容与不变量**：现有 `Agent` / `get_subagent_result` / `stop_subagent` / `resume`
  工具和可见的 `actforce:subagent-notification` 保持兼容；不新增数据库表、不新增依赖、
  不改 v3 session 文件格式（只追加两种隐藏 custom entry 类型）。
- **测试与可观测**：覆盖批量等待三模式、超时、外部/不存在 id 拒绝、并发终态、
  空闲唤醒、运行中 followUp、合并批处理、abort 丢队列后重投、重启重放、opt-out 不唤醒；
  补充结构化日志字段（`parent_session_id` / `child_session_id` / `run_id` / `event_id`）。

## Capabilities

### New Capabilities

- `subagent-coordination`: 批量轮询（`get_subagent_results`）与终态事件驱动（持久事件、
  父会话唤醒、ack/重放、opt-out）的完整行为契约。

### Modified Capabilities

<!-- 无：`openspec/specs/agent-runtime` 已有 subagent 能力，本变更以 ADDED Requirements
     写入 `subagent-coordination`；归档时按需合并进既有 spec。 -->

## Impact

- **后端**：`crates/actforce-core/src/agent_features/subagent_runtime.rs` 为主：
  - `RunInfo` / `SubagentStatusData` / `SubagentResultData` 增加可选 `run_id`（向后兼容缺省）；
  - `SubagentController` 增加终态事件、等待原语、批量查询/等待、父会话唤醒投递与恢复；
  - `Agent` 工具新增 `wake_parent` 参数；新增 `get_subagent_results` 工具；
  - `agent_features/mod.rs` 注册新工具。
- **会话层**：`crates/actforce-core/src/sessions/custom.rs` 增加
  `actforce:subagent-event` / `actforce:subagent-event-ack` 的追加与读取辅助；
  投影继续忽略隐藏 custom entry；现有 `actforce:subagent-notification` 不变。
- **接口**：不新增 HTTP 路由/数据库迁移；工具面新增
  `get_subagent_results`，扩展 `Agent.wake_parent`。`get_subagent_result` 行为保持兼容。
- **前端**：无需新页面；控制面 entry 不展示；父会话被自动唤醒时沿用现有 `/stream`
  的会话事件流与通知展示（后续工作频道可直接消费）。
- **非目标**：进度/提问类事件（仅终态事件；schema 预留 `kind`）、子任务 DAG/依赖、
  跨机器消息、长驻多轮 Supervisor 调度器（由后续工作频道/运行时变更消费本能力）、
  数据库队列表、任意深度递归限额（沿用现有 subagent 能力）。
