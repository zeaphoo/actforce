# Tasks

> 本变更为未来实现设计，以下任务暂不执行。范围：AutonomyAgent（三个 QuickPI runtime / session
> + 共享状态 + 控制器 + 输入/输出适配器接口）；不涉及既有容器/话题类概念命名。
> 前置：`add-subagent-coordination`（执行会话批量轮询与子代理终态事件）。

## 1. 数据模型与共享状态

- [ ] 1.1 定义 `AutonomyAgent`、`AutonomyState`、角色枚举（`interaction` / `thinking` / `execution`）与状态枚举（`active` / `paused` / `stopped`）
- [ ] 1.2 持久化 AutonomyState：`agent_id`、`status`、`goal`、`rules`、`plan`、`execution`、`interaction_summary`、三个 session id、`next_think_at`、`last_activity_at`、`revision`、`updated_at`；选型表或单文档并支持原子写入/乐观版本
- [ ] 1.3 状态读写接口：按角色限制可写字段（交互写规则/需求摘要，思考写计划/指令，执行写结果/阻塞，控制器写状态/session/调度）；版本冲突重试
- [ ] 1.4 单测：状态往返、版本冲突、重启加载、字段权限

## 2. 角色会话与控制器

- [ ] 2.1 `AutonomyController`：创建 AutonomyAgent 时创建三个独立 v3 session（记录 session id）；复用 `SessionRuntime` / `AgentRegistry`，不新增 agent loop
- [ ] 2.2 每个角色独立运行槽与单飞：同一角色同时最多一个 turn；其他事件/指令排队；三个角色之间可并发
- [ ] 2.3 唤醒注入：按角色拼装「角色系统提示 + 精简状态视图 + 触发事件/指令」作为 prompt；避免注入完整原始日志
- [ ] 2.4 事件路由：`input.message`、`requirement.updated`、`plan.updated`、`execution.directive`、`execution.result`、`notification.requested`、`control.*`；跨角色不直接互写 session
- [ ] 2.5 统一发送原语：复用现有 `prompt` / `followUp` / `steer` / `abort` 队列语义；交互运行中排队、执行调整按策略投递
- [ ] 2.6 单测：角色隔离（会话 id/transcript/context 不共享）、路由正确、同角色单飞、重复事件幂等

## 3. 角色配置与工具边界

- [ ] 3.1 交互会话默认提示与工具白名单：无 bash/edit/write 等重工具，仅只读状态/摘要与输出适配器；可确认需求、回答状态、发控制请求
- [ ] 3.2 思考会话提示与工具白名单：按目标主动探索/规划，只读/探索类工具 + 写计划/执行指令/通知请求，不直接生产写文件、不直接对外发消息
- [ ] 3.3 执行会话提示与工具集：完整工作工具 + subagent（`Agent`、`get_subagent_results`、`stop_subagent`、`resume` 等）；不直接对外回复、不修改 `goal`/`rules`
- [ ] 3.4 工具调用结果与状态回写由控制器/只读工具封装，限制角色越权
- [ ] 3.5 单测：各角色工具实际可见性、越权操作被拒绝

## 4. 触发与主动循环

- [ ] 4.1 外部输入适配器接口：输入事件规范化后只进入交互会话；输出经输出适配器发送；保持消息幂等/至少一次
- [ ] 4.2 目标触发：`goal` 为空时思考会话不自动唤醒；设置/修改目标后唤醒思考；清空目标后停止思考调度
- [ ] 4.3 思考唤醒：需求/规则更新、执行结果/阻塞、定时 `next_think_at`；每次唤醒后计算下一次唤醒时间（最小间隔/冷却/退避）
- [ ] 4.4 执行指令与单飞：思考产出 directive 唤醒执行；执行运行中追加调整走 follow-up/steer；不并行开第二个执行 turn
- [ ] 4.5 结果回传：执行结束/失败/阻塞写状态并唤醒思考；思考可请求交互对外通知
- [ ] 4.6 防自循环与预算：无事件/定时器不得自触发；思考/执行/交互分别有 turn/超时/预算上限；连续失败可降低频率/暂停并通知
- [ ] 4.7 单测：无目标空闲、目标唤醒、事件合并、连续唤醒退避、执行结果唤醒思考、用户消息与执行并行不阻塞

## 5. 生命周期、停止与恢复

- [ ] 5.1 状态机 `active` / `paused` / `stopped`：暂停停思考调度与新指令；停止同时 abort 当前执行并默认停止其未完成 subagent；交互仍可响应与查询
- [ ] 5.2 恢复：从持久状态恢复思考调度/未处理事件；不重复投递已处理事件
- [ ] 5.3 重启恢复：读取 AutonomyState 与三个 session；处理运行中 session 的中断修复/标记；恢复执行结果与待处理队列
- [ ] 5.4 单测：暂停/恢复/停止、停止清理 timer 与 subagent、重启恢复不重复派发

## 6. 接口、可观测与验收

- [ ] 6.1 定义未来管理接口契约（创建、查看状态、设置目标/规则、暂停/恢复/停止、发送输入、读取三个会话记录与结果）；本阶段只记录契约
- [ ] 6.2 结构化日志字段：`agent_id`、role、`session_id`、事件类型、状态转换、错误；不记录完整正文/敏感信息
- [ ] 6.3 测试矩阵：三角色协作端到端（输入 → 交互 → 思考 → 执行 → subagent 并行 → 结果 → 思考 → 交互通知）
- [ ] 6.4 依赖确认：执行会话使用 `add-subagent-coordination` 的批量轮询与终态事件；未落地前可先实现阻塞接口
- [ ] 6.5 文档：补 AutonomyAgent 运维/状态说明；运行 `openspec validate add-autonomy-agent --strict`

## 7. 后续独立变更（不阻塞本变更）

- [ ] 7.1 多个 AutonomyAgent 协作/编队
- [ ] 7.2 任务依赖图与工作流引擎
- [ ] 7.3 具体输入/输出适配器实现（邮件、聊天、Webhook 等）
- [ ] 7.4 长期记忆与跨会话知识存储
