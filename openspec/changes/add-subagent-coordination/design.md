# Design

## Context

现有 subagent 实现位于 `crates/actforce-core/src/agent_features/subagent_runtime.rs`、
`subagents.rs` 和 `crates/actforce-core/src/sessions/custom.rs`。已有关键事实：

| 能力 | 现状 |
|---|---|
| 并行启动 | `Agent` 工具支持 `run_in_background`；同一轮多个工具调用走 harness 的 `HarnessToolExecution::Parallel`；`SubagentController` 用信号量限制并发（`max_concurrent` 默认 10，可配 1..32） |
| 前台等待 | `Agent` 前景调用在 `run_to_completion` 中启动子 prompt，`wait_for_terminal` 每 25ms sleep 轮询直到终态或 `wait_ms` 超时 |
| 单个查询 | `get_subagent_result(agent_id, wait, wait_timeout)` 每 50ms sleep 轮询单个子 session；仅接受一个 id |
| 终态落盘 | 子 session 追加 `actforce:subagent-status` / `actforce:subagent-result`；父 session 追加可见 `custom_message` 类型的 `actforce:subagent-notification`（结果截断 4000 字符） |
| 父子关系 | 子 session header 有 `parentSession`；custom entry 带 `parentSessionId`；`session_is_child_of` 校验归属 |
| 父会话运行机制 | `SessionRuntime::send_command` 支持 `prompt`（空闲时启动一轮并等待结算；运行中按 `streamingBehavior` 入队）、`steer`、`followUp`、`abort`；`abort` 会清空 queued steer/follow-up |
| 并发/生命周期 | `AgentRegistry` 记录 `begin/end_subagent_run` 与 `subagents_active_ids`；空闲会话会被 reaper 回收，但 session 文件持久 |
| 持久化 | 不新增数据库表；v3 JSONL session 是 append-only 事实来源；未知 `custom` entry 不进入模型上下文 |

缺口：没有批量查询/等待、等待是 sleep-loop、终态没有作为持久事件交付给父会话、父会话
空闲/运行中的后续处理没有自动化、重启后没有 pending/ack 语义。

## Goals / Non-Goals

**Goals**

- 一次调用可查询/等待同一父会话下的多个子 agent（`get_subagent_results`）。
- 子 agent 终态通过持久事件驱动父会话：运行中不打断地 follow-up，空闲时自动唤醒；
  父会话被停止/显式关闭唤醒时不乱唤醒，事件不丢且可重放。
- 批量等待和事件唤醒共享同一终态转换源，行为一致、无漏唤醒、无重复终态事件。
- 保持现有工具/通知/会话格式兼容；不新增数据库迁移、不新增依赖。

**Non-Goals**

- 不实现进度/提问事件（未来可用同一 `kind` 字段扩展）、不做子任务 DAG/依赖调度。
- 不做跨机器/跨进程消息总线；不做工作频道 UI 或长驻 Supervisor 调度器（后续变更消费本能力）。
- 不改变 `max_concurrent`、profile/tool 权限、子 agent 递归能力或子 session 生命周期的既有语义。
- 不为历史遗留的子 agent（崩溃后读到 `interrupted`）凭空补发事件；恢复靠持久状态 + 批量查询。

## Decisions

### 1. 一次终态转换，两个出口

在 `SubagentController` 的终态路径（`finish` 及 `stop`/错误/abort 的结算分支）统一做：

```text
子 run 终态转换（每 run 恰好一次）
  ├─ 1. 子 session 写 status + result（现有）
  ├─ 2. 父 session 写可见通知 actforce:subagent-notification（现有，保留）
  ├─ 3. 若为背景调用且 wake_parent/唤醒开关允许：
  │      父 session 写隐藏事件 actforce:subagent-event（持久 inbox）
  ├─ 4. 通知内存/broadcast 等待者（Notify/条件唤醒）
  └─ 5. 调度该父会话的唤醒投递（单飞）
```

**`run_id`**：`start` 和 `resume` 每次调用分配新的 `run_id`（UUID），写入 `RunInfo`、
子 session 的 status/result custom entry。同一子 session 被 `resume` 后的第二次执行是新的
run，产生新的事件与终态，不能复用旧 `run_id`；旧文件缺 `run_id` 时按「run_id = 初始 run」
兼容读取。

**终态一致性**：先写子 session 状态/结果，再写父通知与事件；任意父写成写失败时子状态仍
可被批量查询读取，记录 warning，不阻塞子 run 结束。事件/通知只对本次 run 的**第一次终态**
发出；重复的 `finish` 路径幂等丢弃。

**等待原语**：`SubagentController` 维护每个子 run 的状态变更通知（`tokio::sync::Notify`
或 watch channel；按 `child_session_id`/`run_id` 定位）。所有 `wait` 路径：

```text
注册通知 → 检查当前快照（含持久化 child 文件）→ 满足则返回 → 否则等待通知/超时 → 复查
```

禁止在等待循环里固定 sleep 轮询。并发完成发生在「快照与注册之间」时，通知已注册保证
不会丢失；终态之后的 `get` 从文件读取，不依赖内存 `runs` map。

### 2. 批量轮询：`get_subagent_results`

**工具契约**

```jsonc
{
  "agent_ids": ["child_session_id", "..."], // 可省略/空数组 = 当前父会话全部子 agent
  "wait": "none" | "any" | "all",            // 默认 "none"
  "wait_timeout": 30                         // 秒；仅 wait != none 生效；默认 30
}
```

- **子会话集合解析**：显式 `agent_ids` 时逐一用现有归属校验（必须是当前父会话的子 session，
  未知/非子会话直接返回工具错误，不泄露其他会话信息）；省略/空数组时从父 session 的
  subagent metadata/notification entries 与 `SubagentController.runs` 合并收集所有子 session id
  （按 `created_at` 排序、去重），包含已结束并从内存移除的持久子会话。
- **等待语义**：
  - `none`：立即返回当前快照；
  - `any`：集合中**任一**子 agent 处于终态（或超时）即返回；若调用时已有终态则立即返回；
  - `all`：全部处于终态（或超时）才返回；空集合立即返回空结果；
  - 超时不报错，返回 `timed_out: true` + 当前状态快照。
- **返回结构**（工具文本为简短摘要，details 为结构化 JSON）：
  ```jsonc
  {
    "wait": "all",
    "timed_out": false,
    "agents": [
      {
        "agent_id": "...",
        "run_id": "...",
        "status": "running|completed|failed|aborted|interrupted|queued|starting",
        "terminal": false,
        "description": "...",
        "profile": "general",
        "result": "（仅终态，截断摘要）",
        "error": null
      }
    ]
  }
  ```
- **兼容**：保留 `get_subagent_result(agent_id, wait, wait_timeout)` 不变（单 id、wait 布尔）。
  内部可用同一等待原语实现；`wait` 布尔等价于单元素的「等到该 agent 终态」。现有
  `wait_ms`/`DEFAULT_WAIT_MS` 语义不被批量工具改变。
- **防忙轮询**：批量工具不要返回前多次轮询 sleep；等待期间模型不产生额外 turn。

### 3. 事件持久化：父 session 的隐藏 inbox

父 session JSONL 追加两个**隐藏** custom entry（`type: "custom"`，不是 `custom_message`，
不投影进模型上下文、UI 不渲染）：

```jsonc
// customType = "actforce:subagent-event"
{
  "version": 1,
  "event_id": "evt_...",              // UUID，随 run 终态唯一
  "run_id": "...",
  "child_session_id": "...",
  "parent_session_id": "...",
  "kind": "terminal",                 // 预留 progress/question
  "status": "completed|failed|aborted",
  "profile": "general",
  "description": "...",
  "summary": "有界摘要（≤1000字符）",
  "error": "有界错误（≤1000字符）",
  "created_at": "ISO8601",
  "wake": true                        // 是否请求自动唤醒
}

// customType = "actforce:subagent-event-ack"
{ "event_id": "evt_...", "acked_at": "ISO8601", "outcome": "delivered|suppressed|overflow" }
```

- **写入时机**：仅在 `run_in_background = true` 且 `wake_parent` 为真（默认 true）时写
  `subagent-event`；前景调用不写唤醒事件（结果已同步返回）。`wake_parent = false` 时仍写
  原有的子状态/结果与可见通知，但不产生待唤醒事件。
- **摘要有界**：事件只存摘要，不存完整结果；完整结果由 `get_subagent_results` 或子 session
  读取。避免父 transcript/上下文被大结果撑爆。
- **pending 判定**：按父 session entries 顺序扫描，`subagent-event` 的 `event_id` 若没有
  对应 `subagent-event-ack` 即为 pending；重复事件 id 只算一条；`ack` 幂等。
- **重启恢复**：打开/恢复父会话（`AgentRegistry::open` / `open_by_id` / `ensure_ready` 路径）
  时触发一次 pending 扫描；若父会话当前离线（无 live runtime）不发起推理，等会话被实际打开
  后再处理。进程崩溃窗口内的 pending 事件重新投递。
- **事件上限**：每个父会话 pending 事件队列有界（如 256 条）；超限时合并/丢弃最旧的非终态
  重复项并记 `overflow` ack + warning，不能无限增长。

### 4. 父会话唤醒投递

新增 `SubagentWakeDispatcher`（可放在 `SubagentController` 内或相邻模块），按父 session id
串行化投递：

```text
事件追加到父 session（pending）
        │
        ▼
  [防抖/批处理窗口，如 200ms]
  收集所有 pending 事件 → 合并为一个信封 prompt
        │
        ├─ 父会话正在运行：send_command({"type":"prompt", "message":信封,
        │                               "streamingBehavior":"followUp"})
        │       （不默认 steer，不打断当前工具/轮次；沿用现有运行中排队逻辑）
        │
        ├─ 父会话空闲：send_command({"type":"prompt", "message":信封,
        │                           "streamingBehavior":"followUp"})
        │       （空闲时就是启动一轮新 run；异步 spawn，不阻塞子 run finish）
        │
        └─ 父会话唤醒开关关闭 / 无 live runtime：
                不发送，事件保持 pending
```

**为什么复用一个 `prompt` + `followUp`**：`SessionRuntime::send_command` 对 QuickPI 的
`prompt` 已在运行中按 `streamingBehavior` 入队、空闲时启动；不需要新造调度协议。调用必须
`tokio::spawn` 出去，不能阻塞子任务的 `finish()`（空闲 `send_command` 会等整轮结束）。

**信封格式**（合成 user message，含稳定标记便于 ack 校验与模型识别）：

```text
[actforce:subagent-events]
1 个子任务已结束：
- event_id=evt_... child_session_id=... run_id=... status=completed
  description=...
  summary=...
请调用 get_subagent_results(agent_ids=[...]) 获取完整结果并决定下一步。
```

**批处理与单飞**

- 同一父会话同一时刻最多一个唤醒投递在途；事件在窗口内合并为一个信封；
- 父会话运行中已有排队的 follow-up 时，新事件留在 pending，等该批投递被消费/下一轮再合并，
  避免连续追加大段重复上下文；
- 事件按 `event_id` 去重，同一 run 的重复终态不重复唤醒。

**ack 时机与不丢事件**

- **ack 只在信封消息真正持久化进入父 session transcript 后写入**
  （可通过父 session entries 中出现该 `event_id` 的信封文本/控制 entry 验证）；
- 若父会话正在运行，`send_command` 返回 queued 不代表已被模型消费；abort / `clearQueue` /
  `compact` 丢弃队列时，未落入 transcript 的事件必须保持 pending；
- 父会话再次空闲/恢复/下一次打开时重新投递，事件投递语义是**至少一次**；同一 `event_id`
  不变，信封带 `event_id`，模型/上层可按 id 幂等处理；测试覆盖 abort 清队列后的重投；
- 避免确认竞态：投递器在发送前标记 in-flight，收到/观测到持久信封后再 ack；崩溃在
  「persist 后、ack 前」会重投一次，这是可接受的 at-least-once 窗口。

**唤醒开关与停止语义**

- `wake_parent` 参数默认 `true`（仅 `run_in_background=true` 有意义）；`false` 时 opt-out。
- 父会话级别还有一个运行态唤醒开关（内存，默认开启；由调用方/未来 Supervisor 通过
  controller API 暂停/恢复）。当父会话被显式 `abort`/停止时，运行时暂停自动唤醒，避免用户
  刚点停止又被后台子任务唤醒；事件保持 pending，父会话被显式恢复（新用户消息或重新打开/
  恢复开关）后按批投递。**不要求本变更实现工作频道的业务状态**，只需提供这个 gate 与默认
  行为。
- 父会话被删除/会话文件不可写时，事件不再投递，记录 warning；子 session 的终态仍可查。

### 5. 并发、竞态与恢复

| 场景 | 处理 |
|---|---|
| 两个子任务同一时刻完成 | 各自终态只发一次事件；批处理窗口合并成一个信封一次唤醒 |
| waiter 注册前/后子任务刚好结束 | 注册 Notify → 复查快照；终态从持久文件读取，不丢唤醒 |
| `stop` 与自然完成竞争 | `finish` 是唯一终态写入口，CAS/幂等保证只有第一个终态写 status/result/event |
| 父会话正在运行且已有 follow-up | `send_command` 按现有队列语义排队，不并发起新 prompt；投递器单飞 |
| abort 清空父队列 | 未持久化的信封不 ack；pending 事件在父会话恢复/下次打开时重投 |
| 进程重启 | 子状态从 child session 读取；父 pending 事件在 session 打开时扫描并重投；缺 run_id 的旧数据按 legacy 兼容 |
| 父 session JSONL 写入失败 | 子终态已落盘（可批量查询）；warning 记录，事件不阻塞子任务结束；下次打开时根据子状态无事件可补发，符合「仅 live 终态发事件」的边界 |
| 重复 `finish` / 重复 `resume` | 每次 `resume` 新 `run_id`/新 `event_id`；同一 run 重复结算幂等丢弃 |

### 6. 代码落点与兼容

- `subagent_runtime.rs`
  - `RunInfo` 增 `run_id: Option<String>`；`StartRequest` 保持公开字段兼容；
  - `SubagentController` 内新增 `terminal_waiters`（Notify/watch）、批量 `snapshot` /
    `wait_for` / `children_of`、`wake_parent` 投递器与开关；
  - `SubagentController::finish` 中追加事件写入、parent notification 保留、通知 waiter、
    调度投递；
  - `AgentToolRs` schema 增 `wake_parent`；新增 `GetSubagentResultsTool`；
  - `harness_tools` 注册 `get_subagent_results`。
- `sessions/custom.rs`
  - 新增 `SUBAGENT_EVENT_CUSTOM_TYPE` / `SUBAGENT_EVENT_ACK_CUSTOM_TYPE`、
    追加/读取 pending/ack 的辅助；投影与 UI 对隐藏 `custom` 类型继续忽略/不展示。
  - 若现有 `RunInfo` 序列化需要兼容旧 custom entry，`run_id` 使用缺省/可选反序列化。
- `agent_features/mod.rs` 无需新模块依赖；不增数据库迁移、不增 Cargo 依赖。
- **UI**：父会话自动唤醒时沿用 `/stream` 的 `agent:<parent_session_id>` 事件流与 transcript
  刷新；控制面 custom entry 不进 transcript，前端无需新组件。

### 7. 非目标与后续

- **进度/提问事件**：本变更只发 `kind = "terminal"` 的终态事件；`progress` / `question`
  可通过同一事件结构扩展（留字段/预留写入点），不改变批量/唤醒契约。
- **工作频道 / Supervisor**：本变更只提供底层能力（批量查询 + 持久终态事件 + 唤醒），
  工作频道的 Supervisor、任务板、停止/恢复策略由后续变更消费本能力。
- **跨进程/多进程锁**：单用户本地单进程前提；重启重放依赖 session log 扫描，不做分布式队列。
- **深度/并发控制**：沿用现有 subagent profile/信号量；本变更不加词法深度限制，避免改变
  现有能力边界。

## Risks / Trade-offs

- **行为变化**：`run_in_background=true` 默认 `wake_parent=true`，后台子任务结束会自动唤醒
  父会话（消耗额外一次模型轮次）。提供 `wake_parent=false` opt-out 与父会话唤醒开关；
  前台调用、已有通知格式保持不变。
- **上下文膨胀**：事件摘要必须截断；完整结果留子 session 通过工具/查看获取；信封合并批处理。
- **at-least-once 重投**：崩溃/abort 窗口可能重复投递一次同一 `event_id`；信封带 id，
  上层可幂等；不承诺 exactly-once（跨两个 JSONL 文件无法原子事务）。
- **跨文件顺序**：子 session 与父 session 是两个文件，不是同一事务；先落子状态再写父事件，
  崩溃可能留下「子已完成、父无事件」，但批量轮询仍可读到终态（可接受的降级）。
- **自动唤醒成本**：事件队列有界、批处理防抖、单飞；不对子任务数量/递归做新限制，
  成本护栏由上层调度器负责。

## 归档说明

主 spec `openspec/specs/agent-runtime/spec.md` 现有「codemode、MCP 与 subagent profile」条目
仅描述旧的单查工具与状态/结果 entry，尚未包含 `get_subagent_results`、终态事件 inbox 与
`wake_parent` 唤醒语义。本 change 归档时需把 `specs/subagent-coordination/spec.md` 的增量与
该主 spec 条目合并更新；归档前不直接修改主 spec，避免与 change delta 冲突。
