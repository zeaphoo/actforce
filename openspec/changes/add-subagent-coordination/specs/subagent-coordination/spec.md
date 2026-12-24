# Spec Delta

## Purpose

为 QuickPI 的 subagent 运行时定义两种协作能力：**批量轮询**（一次查询/等待同一父会话下的
多个子 agent）与**终态事件驱动**（子 agent 终态持久化为父会话 inbox 事件并唤醒父会话处理，
支持重启重放与 opt-out）。两者共享同一终态转换源，与现有单个查询工具和可见通知兼容。

## ADDED Requirements

### Requirement: 批量查询与等待工具

系统 SHALL 提供 `get_subagent_results` 工具，接受可选的 `agent_ids`（字符串数组）、
`wait`（`none` / `any` / `all`，默认 `none`）与 `wait_timeout`（秒）。每个返回项 MUST 含
`agent_id`、`run_id`、`status`、`terminal`、`description`、`profile`，终态项含结果摘要或错误。
现有 `get_subagent_result(agent_id, wait, wait_timeout)` 的契约与默认行为 MUST 保持不变。

#### Scenario: 一次查询多个子任务
- **WHEN** 父会话启动三个后台子 agent 后调用 `get_subagent_results({agent_ids:[a,b,c], wait:"none"})`
- **THEN** 立即返回三个子 agent 的当前状态与摘要，不阻塞

#### Scenario: 旧单查工具保持兼容
- **WHEN** 调用 `get_subagent_result(agent_id, wait, wait_timeout)`
- **THEN** 仍按原单 id 语义查询或等待，参数与结果行为不变

### Requirement: 批量等待语义与超时

`wait="none"` MUST 立即返回状态快照。`wait="any"` MUST 在集合中任意一个子 agent 到达终态
或超时时返回；调用时已有终态 MUST 立即返回。`wait="all"` MUST 在全部子 agent 到达终态或
超时后返回。超时 MUST NOT 报错，MUST 返回 `timed_out: true` 与当时完整快照；空集合 MUST
立即返回空结果。

#### Scenario: 等待任意一个完成
- **WHEN** 三个后台子 agent 中任意一个先到达终态且父会话调用 `wait:"any"`
- **THEN** 在该子 agent 终态后立即返回，不等待另外两个，并返回三者当前快照

#### Scenario: 等待全部超时
- **WHEN** `wait:"all"` 且 `wait_timeout` 到期仍有子 agent 未终态
- **THEN** 返回 `timed_out: true` 与各子任务当前状态，不返回错误

#### Scenario: 空集合立即返回
- **WHEN** 父会话没有子 agent 且调用任意 `wait` 模式
- **THEN** 立即返回空 agents 列表

### Requirement: 子会话集合解析与归属校验

`agent_ids` 省略或为空数组时，系统 MUST 解析为当前父会话的全部子 agent，包含已结束并从内存
移除的持久子会话。显式 id MUST 逐一校验为当前父会话的子会话；未知 id 或属于其他父会话的
id MUST 返回工具错误，MUST NOT 泄露其他会话信息。

#### Scenario: 省略 agent_ids 枚举全部子会话
- **WHEN** 父会话调用 `get_subagent_results` 且不传 `agent_ids`，其中部分子 agent 已结束或进程已重启
- **THEN** 从父 session 持久 subagent 记录与内存状态合并返回全部子 agent（含终态的持久子会话）

#### Scenario: 拒绝非子会话 id
- **WHEN** 请求包含其他父会话的子 session id 或不存在的 id
- **THEN** 返回工具错误，不泄露该会话状态，不等待其他 id

### Requirement: 等待基于事件而非轮询

批量等待 MUST 基于状态变更通知加快照复查实现，MUST NOT 以固定间隔 sleep 反复查询。等待者
MUST NOT 漏掉发生在「读取快照与注册等待」之间的终态；终态状态与结果 MUST 从子 session 持久化
记录读取，MUST NOT 依赖仅存在于内存的运行表。

#### Scenario: 终态发生在注册等待边界
- **WHEN** 子 agent 在调用读取快照之后、进入等待之前完成
- **THEN** 等待调用立即返回终态，不挂起到超时

#### Scenario: 重启后的终态可读
- **WHEN** 子 session 已结束且进程重启后再批量查询
- **THEN** 从持久化子 session 读取 `status` 与结果摘要，不依赖内存 runs 表

### Requirement: 唯一 run_id 与幂等终态

每次子 agent `start` / `resume` 调用 MUST 分配唯一 `run_id`，并写入 `RunInfo` 与子 session 的
状态/结果 custom entry。同一 `run_id` 的第一次终态（`completed` / `failed` / `aborted`）只发出
一次终态记录；重复结算 MUST 幂等。`resume` 同一子 session MUST 产生新的 `run_id`。

#### Scenario: 重复结算不重复发事件
- **WHEN** 同一 run 的终态结算路径被重复触发
- **THEN** 只存在一条 `actforce:subagent-event`，可见通知也不重复

#### Scenario: resume 产生新 run
- **WHEN** 对同一已结束子 session 调用 `resume` 并再次完成
- **THEN** 第二次执行有新的 `run_id` 和新的 `event_id`，不影响第一次事件的 pending/ack 状态

### Requirement: 终态事件持久化与隐藏

后台子 agent（`run_in_background = true`）到达终态时，系统 MUST 先持久化子 session 终态状态
与结果，保留父 session 可见通知 `actforce:subagent-notification`，并在未 opt-out 时向父
session JSONL 追加隐藏自定义事件 `actforce:subagent-event`。事件 MUST 含唯一 `event_id`、
`run_id`、`child_session_id`、`parent_session_id`、`kind: "terminal"`、`status`、描述、有界
摘要/错误（各 ≤1000 字符）与 `created_at`。隐藏控制面 entry MUST NOT 进入模型上下文投影，
MUST NOT 作为聊天消息渲染。

#### Scenario: 后台子任务完成写入事件
- **WHEN** 后台子 agent 正常完成
- **THEN** 子 session 写入 completed 状态/结果，父 session 出现一条可见通知和一条带 `event_id` 的 `actforce:subagent-event`

#### Scenario: 控制面 entry 不进入上下文
- **WHEN** 父会话后续读取 transcript 或模型上下文
- **THEN** `actforce:subagent-event` 与其 ack 不出现在消息投影或聊天界面中

#### Scenario: 摘要截断
- **WHEN** 子 agent 的结果或错误文本超过长度上限
- **THEN** 事件中的摘要/错误被截断到上限，完整内容仍可通过子 session 或批量查询读取

### Requirement: 唤醒事件生成范围

仅后台调用且未禁用唤醒时 MUST 产生待唤醒事件：`wake_parent` 在 `run_in_background = true` 时
默认 `true`，为 `false` 时 MUST 不追加 `actforce:subagent-event`；前景调用 MUST 不产生待唤醒
事件（结果同步返回）。opt-out 或前景调用 MUST 仍保留子状态/结果与可见通知。

#### Scenario: wake_parent=false 不产生唤醒事件
- **WHEN** 背景子 agent 以 `wake_parent=false` 启动并完成
- **THEN** 子终态仍可查询、可见通知仍存在，但父 session 不新增 `actforce:subagent-event`

#### Scenario: 前景调用无事件
- **WHEN** 子 agent 以前景方式运行并返回结果
- **THEN** 不新增 `actforce:subagent-event`，父会话不被自动唤醒

### Requirement: 事件驱动父会话唤醒策略

存在 `wake: true` 的 pending 终态事件时，系统 MUST 向父会话投递包含稳定标记与事件摘要的信封。
父会话运行中 MUST 以 `followUp` 语义投递，MUST NOT 默认用 `steer` 打断当前工具/轮次且 MUST NOT
并发启动第二个 run。父会话空闲时 MUST 自动启动一次新 prompt/run。投递 MUST 异步进行，MUST NOT
阻塞子任务终态结算。信封 MUST 包含各事件 `event_id`、`child_session_id`、`run_id`、`status`、
`description`、`summary` 及可调用 `get_subagent_results` 获取完整结果的提示。

#### Scenario: 空闲父会话被完成事件唤醒
- **WHEN** 父会话空闲且一个 `wake_parent=true` 的后台子 agent 完成
- **THEN** 父会话自动启动一轮新的 prompt，信封包含该子任务的 `event_id`、`run_id`、状态和摘要

#### Scenario: 运行中父会话收到 follow-up 而非打断
- **WHEN** 父会话正在执行工具且后台子 agent 完成
- **THEN** 事件信封以 follow-up 进入父会话队列，不并行启动第二个 run，不 steer 打断当前工具

### Requirement: 事件合并与单飞投递

同一父会话同一时刻 MUST 至多一个唤醒投递在途。短窗口内的多个终态事件 MUST 合并为一个信封，
只产生一次唤醒投放；同一 `event_id` MUST 去重，不重复唤醒。

#### Scenario: 多个终态合并一次唤醒
- **WHEN** 两个后台子 agent 在合并窗口内先后完成
- **THEN** 父会话只收到一个包含两个 `event_id` 的合并信封，只启动/排队一次投放

#### Scenario: 重复事件去重
- **WHEN** 同一 `event_id` 在队列中出现两次
- **THEN** 只投递一次，不产生第二条唤醒

### Requirement: 消费确认、至少一次与重放

系统 MUST 仅在信封消息已持久化进入父 session transcript 后写入
`actforce:subagent-event-ack`。父会话 abort、清空队列或压缩丢弃未持久化信封时，事件 MUST
保持 pending，并在父会话恢复、再次空闲或下次打开时重投。投递语义 MUST 为至少一次，同一事件
重投 MUST 复用同一 `event_id`。父 session 重新打开时 MUST 扫描未 ack 的 pending 事件并续投；
已有 ack 的事件 MUST NOT 重投。

#### Scenario: abort 丢队列后重投
- **WHEN** 父会话在信封尚未持久化时 abort 或清空队列，随后恢复
- **THEN** 事件保持 pending，恢复后以相同 `event_id` 重新投递，不丢失

#### Scenario: 重启后重放未消费事件
- **WHEN** 进程重启或父会话重新打开，父 session 中存在无 ack 的 pending 事件
- **THEN** 系统扫描并续投这些事件；已有 ack 的事件不重投

### Requirement: 唤醒开关、停止与队列边界

系统 SHALL 提供父会话级自动唤醒开关（默认开启）。父会话被显式停止/暂停自动唤醒、或不存在
live runtime 时 MUST NOT 唤醒，事件保持 pending；恢复或重新打开后按批续投。每个父会话的
pending 事件队列 MUST 有界；溢出 MUST 合并或丢弃最旧事件、写 `outcome="overflow"` 的 ack 并
记录 warning，MUST NOT 无限增长。父 session 被删除或不可写时 MUST NOT 崩溃或阻塞子任务结算。

#### Scenario: 停止后不自动唤醒
- **WHEN** 父会话自动唤醒开关关闭时后台子 agent 完成
- **THEN** 不启动/排队新 prompt，事件保持 pending 或不存在；子终态仍可通过批量工具查询

#### Scenario: 队列溢出有界
- **WHEN** 父会话长期不可唤醒导致 pending 事件超过上限
- **THEN** 丢弃或合并最旧事件并写 `outcome="overflow"` ack 与 warning，队列长度不超过上限

### Requirement: 跨文件顺序与崩溃恢复边界

子 session 与父 session 是独立 JSONL 文件。系统 MUST 先持久化子终态状态/结果，再写父通知与
事件；父写入失败 MUST 记录 warning 且 MUST NOT 改变子终态的可查询性，也 MUST NOT 阻塞子任务
结算。终态事件仅在 `SubagentController` 的 live 终态转换时产生；进程崩溃后持久化的非终态子
session 被读取为 `interrupted` 时 MUST NOT 补发历史事件。

#### Scenario: 父写入失败仍可查询子终态
- **WHEN** 父 session 事件追加失败
- **THEN** 子 session 仍保存终态与结果，批量查询可读到终态，系统记录 warning

#### Scenario: 崩溃后的 interrupted 不补发事件
- **WHEN** 进程在子 agent 运行中退出，重启后读取该子 session 状态为 `interrupted`
- **THEN** 批量轮询能看到 `interrupted` 终态，但父 session 不会凭空新增该 run 的终态事件

### Requirement: 共享终态源与可观测性

批量等待、事件唤醒与可见通知 MUST 共享同一终态转换源：同一 run 的终态对所有观察者一致，
同一 run MUST 至多产生一条终态事件与一条可见通知。系统 MUST 为事件写入、投递、ack、重投、
溢出记录结构化日志，包含 `parent_session_id`、`child_session_id`、`run_id`、`event_id`、
`status`，MUST NOT 记录完整结果正文。本变更 MUST NOT 新增数据库表或外部依赖。

#### Scenario: 等待与事件终态一致
- **WHEN** 子 agent 完成时既有 `get_subagent_results(wait:"all")` 等待者又有事件唤醒投递
- **THEN** 两者观察到相同的 `run_id`、终态、结果摘要/错误，且只产生一条终态事件

#### Scenario: 无数据库迁移
- **WHEN** 应用本变更并启动既有数据目录
- **THEN** 不需要执行数据库迁移，旧 session 文件可正常读取，缺失 `run_id` 的旧 subagent 记录按兼容路径处理
