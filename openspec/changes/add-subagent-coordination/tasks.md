# Tasks

> 范围：在 `actforce-core` 现有 subagent 运行时上补齐**批量轮询**与**终态事件驱动**两种协作方式。
> 不改数据库 schema、不新增依赖、不改变现有 subagent profile/并发上限语义。

## 1. 状态、run_id 与等待原语

- [ ] 1.1 `RunInfo` 与子 session 的 `actforce:subagent-status` / `subagent-result` custom entry 增加可选 `run_id`；`start()` / `resume()` 每次调用生成新 `run_id`；旧文件缺字段时兼容读取（legacy fallback）
- [ ] 1.2 `SubagentController` 增加终态通知原语（`Notify` 或 watch，按 `child_session_id` / `run_id` 定位），在同一处终态转换中通知等待者；`get` 对持久化子 session 的状态读取不依赖内存 runs map
- [ ] 1.3 重写 `wait_for_terminal` / 单 id 等待逻辑为「注册通知 → 复查快照 → 等待通知/超时 → 复查」，移除固定 25ms/50ms 轮询循环
- [ ] 1.4 `stop` / abort / 错误分支与自然完成共享同一终态写入口，保证同一 run 只写一次终态；并发终态单测

## 2. 批量查询与等待

- [ ] 2.1 `SubagentController` 新增：
  - `children_of(parent)`：合并父 session 中 subagent metadata/notification entries 与 `runs` 内存集合，按创建时间排序去重，包含已结束的持久子 session；
  - `snapshot(parent, ids)`：校验每个 id 必须是当前父会话的子 session，返回状态/结果快照；
  - `wait_subagents(parent, ids, mode: none|any|all, timeout)`：基于 §1 的通知原语实现，超时返回当前快照并带 `timed_out`
- [ ] 2.2 归属校验：未知 id / 其他父会话的子 session 返回工具错误且不泄露信息；空 `agent_ids` 解析为全部子 agent；无子 agent 返回空列表
- [ ] 2.3 新增工具 `get_subagent_results`（schema：`agent_ids?`, `wait? = none|any|all`, `wait_timeout?` 秒，等待时默认 30s）；工具文本摘要 + details 结构化数组；在 `harness_tools` / `agent_features` 注册
- [ ] 2.4 `get_subagent_result` 保持原有单 id/wait 布尔/默认 1800s 契约，内部复用新的等待原语；回归测试确保旧调用不变
- [ ] 2.5 测试：
  - `wait:none` 立即返回多子任务快照；
  - `wait:any` 在任一子任务完成时立即返回（不等其他）、已终态时立即返回、超时返回快照；
  - `wait:all` 等待全部/超时；空集合立即返回；
  - 完成发生在「注册等待」边界不丢通知；外部/未知 id 拒绝；`agent_ids` 省略枚举全部持久子任务（含重启后的子 session）

## 3. 终态事件持久化

- [ ] 3.1 `sessions/custom.rs` 增加隐藏 custom entry 类型与辅助：
  - `actforce:subagent-event`（`version`, `event_id`, `run_id`, `child_session_id`, `parent_session_id`, `kind:"terminal"`, `status`, `profile`, `description`, `summary`, `error`, `created_at`, `wake`）
  - `actforce:subagent-event-ack`（`event_id`, `acked_at`, `outcome: delivered|suppressed|overflow`）
  - 读取 pending（无同 event_id ack 的事件）、幂等 ack、重复事件 id 去重；隐藏 custom entry 不进入模型 projection / UI transcript
- [ ] 3.2 `SubagentController::finish`：
  - 保留子 status/result 与父可见 `actforce:subagent-notification`；
  - 后台调用且 `wake_parent != false` 时写一条 `actforce:subagent-event`；摘要/错误有界截断（≤1000 字符）；
  - 同一 run 终态幂等：重复 finish 不再追加事件/通知；
  - 前景调用不写唤醒事件；`wake_parent=false` 仍保留子状态与可见通知但不产生待唤醒事件
- [ ] 3.3 `resume` 同一子 session 生成新 `run_id` / 新 `event_id`，旧 ack 不影响新事件；单测覆盖两轮完成
- [ ] 3.4 写入顺序：子 session 终态先落盘，再写父通知与事件；父写入失败记 warning、不阻塞子任务完成，批量轮询仍可读到终态
- [ ] 3.5 测试：事件字段完整、摘要截断、重复 finish 只一条、`wake_parent=false` 无事件、隐藏 entry 不投影、pending 扫描忽略已 ack

## 4. 事件驱动父会话唤醒

- [ ] 4.1 `Agent` 工具 schema 增加 `wake_parent?: boolean`（默认：`run_in_background=true` 时为 true，前景忽略）；`StartRequest` 向后兼容
- [ ] 4.2 实现父会话 `SubagentWakeDispatcher`：
  - 按 `parent_session_id` 单飞投递；批处理/防抖窗口（如 200ms）内合并 pending 事件为一个信封；
  - 信封内容：`[actforce:subagent-events]` 标记 + 每个事件的 `event_id` / `child_session_id` / `run_id` / `status` / `description` / `summary` + 提示调用 `get_subagent_results`；
  - 用 `SessionRuntime::send_command({"type":"prompt","message":信封,"streamingBehavior":"followUp"})` 异步 `spawn` 投递：父运行中排队不打断（不默认 steer），父空闲时启动新 run；不阻塞子任务 `finish()`
- [ ] 4.3 ack 与防丢：
  - 投递前标记 in-flight；观测到信封已持久化在父 session transcript 后写 `subagent-event-ack`（`outcome=delivered`）；
  - abort / `clearQueue` 丢弃队列导致信封未持久化时，事件保持 pending，父会话恢复/再次空闲时重投；
  - 至少一次语义、`event_id` 不变；父会话删除/不可写时 warning 且不再投递
- [ ] 4.4 父会话唤醒开关：
  - 提供 controller/runtime 级父会话 `wake_enabled` gate（默认开启）；父会话显式 `abort`/停止时暂停自动唤醒，避免刚停止又被后台子任务唤醒；
  - gate 关闭时事件保持 pending；显式恢复（新用户消息/重新打开/恢复开关）后按批投递；
  - 关闭时事件不丢、不误通知
- [ ] 4.5 启动/恢复时 pending 扫描：父 session 打开（`AgentRegistry::open` / `open_by_id` / `ensure_ready` 路径）扫描未 ack 事件并调度续投；无 live runtime 时不发起推理
- [ ] 4.6 队列上限：每父会话 pending 事件有界（如 256 条），超限合并/丢弃最旧并写 `overflow` ack + warning，避免无界增长
- [ ] 4.7 测试：
  - 父空闲 + 一个后台子任务完成 → 自动启动一轮新 prompt，信封包含 event_id/child/status/summary；
  - 父运行中 + 子任务完成 → 以 followUp 排队，不并发第二个 run、不 steer 打断；
  - 两个子任务短时间完成 → 防抖合并成一个信封一次唤醒；
  - abort/清空队列丢弃未持久化信封 → 恢复后重新投递同一 event_id；
  - `wake_parent=false` / 前景调用 / 唤醒开关关闭 → 不唤醒但状态可批量查询；
  - 进程重启 / 重新打开父 session → pending 事件续投，已 ack 不重投；
  - 父会话无 live runtime 或事件写入失败 → 无 panic、warning 日志、子终态可查；

## 5. 兼容、日志与收尾

- [ ] 5.1 回归确认现有 `Agent` / `get_subagent_result` / `stop_subagent` / `resume` 行为、可见 `actforce:subagent-notification` 格式与子会话 UI 展示不变
- [ ] 5.2 结构化日志：events 追加/投递/ack/重投/overflow 时带 `parent_session_id`、`child_session_id`、`run_id`、`event_id`、`status`；不记录完整结果正文/敏感信息
- [ ] 5.3 文档：更新 `openspec/specs/agent-runtime/spec.md` 相关 subagent 描述（归档时）或在本 change 内维护；如有必要补充 `docs/chat-sessions.md` 的 subagent 协作说明
- [ ] 5.4 `cargo test -p actforce-core --lib` 通过；`cargo clippy -p actforce-core` 无新增告警
- [ ] 5.5 运行 `openspec validate add-subagent-coordination --strict`

## 6. 后续独立变更（不阻塞本变更）

- [ ] 6.1 进度/提问事件（`kind: progress|question`）与父子多轮对话
- [ ] 6.2 工作频道 / 自主 Agent 运行时：Supervisor 任务板、调度器与唤醒开关接入、批次停止/恢复
- [ ] 6.3 多父会话 / 跨机器事件投递（如有需要）
