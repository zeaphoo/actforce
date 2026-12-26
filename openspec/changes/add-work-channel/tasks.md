# Tasks

> 本阶段只写设计，以下任务未来实施。依赖：`add-autonomy-agent`（AutonomyAgent 三会话与状态）、
> `add-subagent-coordination`（执行会话批量轮询与终态事件）。范围仅主动工作频道适配与展示，
> 不新增任务/运行数据库表。

## 1. 频道类型与绑定

- [x] 1.1 `ChannelKind::Work`（`work`）加入 `channels/models.rs` 与 `crates/actforce-core/src/channels/kinds.rs`：
  - 能力：`channel_messages = Allowed`、`threads = [Public]`（仅控制器可用）、`presentation = Workbench`、`sections = [Settings, Agent]`；
  - `WorkSettings { thinking_interval_secs }` 校验（最小值/上限、非法 400 `invalid_settings`）；
  - `ChannelSort` / 图标默认 / `GET /api/channel-kinds` 输出更新
- [x] 1.2 工作频道创建流程：`POST /api/channels {kind:"work", ...}` 在同一流程创建并绑定唯一 `AutonomyAgent`；频道与 AutonomyAgent 1:1，禁止重复绑定；失败回滚不留下孤儿
- [x] 1.3 绑定查询/持久化：通过 `channel_id` 关联 AutonomyAgent 状态；`GET /api/channels/{id}/work` 解析绑定，绑定丢失返回明确错误不静默重建
- [x] 1.4 `channels.agent` 作为共享默认配置传给 AutonomyAgent 角色会话；角色工具收紧由 AutonomyAgent 策略处理，频道侧不重复定义权限表
- [x] 1.5 测试：工作频道创建/绑定、能力矩阵、非法设置、重复绑定/缺失绑定错误
- [x] 1.6 参与者模型：创建时默认参与者 = 创建人（owner）+ 绑定的 Agent（虚拟参与者 `agent:<channel_id>`，不进用户身份表）；参与者集合持久化（复用现有频道字段或轻量关系）
- [x] 1.7 成员管理接口：`GET /api/channels/{id}/participants`；`POST /api/channels/{id}/participants {identity_id}`、`DELETE .../{identity_id}`（仅 owner/工作区管理员）；重复添加幂等、不可移除 owner/agent、移除即时生效
- [x] 1.8 参与者可见性：实现参与者版 `ChannelVisibility` 并继承到 thread/执行记录/会话查看；`GET /api/channels` 按参与关系过滤；消息、快照、执行记录、WS/sync 推送统一校验；非参与者/被移除者 404/403，不泄露内容或 session id
- [x] 1.9 参与者测试：默认只有创建人+Agent；添加后可见可聊；移除后请求与旧 WS 实时失效；新成员可看历史；工作区其他未参与者不可见；工作区管理员按既有权限

## 2. 主时间线对话适配

- [x] 2.1 频道 → 交互会话输入适配器：只对当前参与者发出的 `sender_kind = 'user'` 新消息投递 `input.message`（含消息 id、发送者身份/显示名、内容/附件摘要）；所有成员共享同一交互会话，多条消息按序/合并、持久游标/去重，重启不漏不重
- [x] 2.2 交互会话 → 频道输出适配器：交互回复写成 `sender_kind = agent`、`sender_id = agent:<channel_id>` 的频道消息；`client_msg_id = work-reply:<源消息 id>` 幂等；沿用 `message.create` 事件与 WS
- [x] 2.3 防环：agent/system 消息不触发交互会话；同一用户消息重复投递只回复一次
- [x] 2.4 对话中修改目标/规则：交互会话工具按源消息发送者身份做 owner/admin 校验；无权者只聊天不改配置
- [x] 2.5 暂停/停止时聊天仍可用；交互与思考/执行并行不阻塞
- [x] 2.6 测试：用户消息→agent 回复、重复/乱序消息幂等、防环、暂停时聊天、无权重拒改、交互无重工具

## 3. 状态、控制接口与事件

- [x] 3.1 投影 `GET /api/channels/{id}/work` 快照：`autonomy_agent_id`、`status`、`goal`、`rules`、`plan`、`thinking_interval_secs`、`next_think_at`、`current_execution`、`revision`、`updated_at`；只读摘要不返回完整 transcript
- [x] 3.2 控制路由：
  - `PATCH /api/channels/{id}/work` 修改 `goal` / `rules`（版本校验/顺序合并，写 AutonomyState 并唤醒思考）；
  - `POST /api/channels/{id}/work/start`、`pause`、`resume`、`stop`；
  - 仅频道 owner/管理员；权限错误 403；状态冲突返回明确错误（如已停止时 pause 幂等/409 约定）
- [x] 3.3 调度间隔：`PATCH /api/channels/{id}/settings` 的 `thinking_interval_secs` 同步到 AutonomyController（不重复存到 AutonomyState 配置）
- [x] 3.4 事件 `work.state.update`（`channel_events` 持久、低体积 `{autonomy_agent_id, revision, status}`）：状态/计划/目标变化时合并/限频广播；客户端收到后重拉 `/work`；`channel_events` 同步/WS 兼容
- [x] 3.5 测试：快照投影、控制权限、启停/暂停状态机、间隔校验与同步、事件广播与断线补拉

## 4. 执行记录 thread

- [x] 4.1 监听 AutonomyAgent 执行运行开始/结束事件（run id、状态、指令摘要、结果/错误）；每次运行在当前工作频道创建一个只读 thread：
  - `root_message_id = null`、`is_private = false`、`locked = true`；`settings.work_execution` 写元数据（run_id、autonomy_agent_id、session_id、status、started/finished、directive、summary、error）；
  - 结束更新 `settings`（触发 `thread.update`）；可选写入一条 agent/system 摘要消息
- [x] 4.2 保护只读语义：工作频道禁止手工建 thread、禁止向 `work_execution` 记录 thread 发消息、PATCH 不能覆盖内部 `settings.work_execution`；janitor 不自动归档/延迟归档执行记录
- [x] 4.3 执行会话 run 区间：定位并暴露一次运行 in execution session 的区间（隐藏 run marker 或控制器区间元数据），供 thread 视图只展示本次过程
- [x] 4.4 当前执行：`GET /work.current_execution` 与 `running` 状态的执行记录关联；前端置顶高亮并复用 `/stream` `agent:<execution_session_id>` 与 `/api/agent/{id}/state` 实时展示
- [x] 4.5 列表/历史：`GET /api/channels/{id}/threads` 作为执行记录列表（含归档检索）；终止状态与摘要可见
- [x] 4.6 测试：运行→thread 创建/状态更新/摘要、只读限制、当前执行定位、实时与回放所需 session_id/run 区间、归档策略

## 5. 生命周期与恢复

- [x] 5.1 start/pause/resume/stop 映射：active 且 goal 存在才驱动思考；无 goal 保持空闲；stop 取消思考调度并 abort 执行与未完成 subagent；pause 不中断对话
- [x] 5.2 归档/删除频道：先停止并解绑 AutonomyAgent，再归档/删除；记录 thread 随频道级联；会话保留/清理策略实现时确定并记录
- [x] 5.3 重启恢复：加载绑定与 AutonomyState/三个 session；校正残留 running 执行记录为 `interrupted` 或按恢复结果更新；恢复未到期思考调度；消息游标不重放已处理输入
- [x] 5.4 测试：启停/暂停/恢复、归档删除清理、重启恢复、绑定缺失错误、执行中断态校正

## 6. 前端工作台（未来）

- [x] 6.1 `presentation = workbench` 渲染：顶部任务头（状态、目标、规则/计划摘要、间隔、Start/Pause/Stop、设置入口、参与者列表/添加移除入口）；主时间线复用现有聊天/消息组件；执行记录列表复用 thread 容器
- [x] 6.2 thread 面板对 `settings.work_execution` 渲染为执行记录：运行中嵌入现有会话实时过程组件，结束回放区间；隐藏普通 thread 输入框/手动建 thread 入口
- [x] 6.3 当前执行固定提示（运行中/最近一次）与取消/停止入口；`work.state.update` 到达后刷新 `/work` 快照
- [x] 6.4 i18n / 空状态 / 错误提示（无目标、绑定缺失、无执行记录、已暂停）
- [x] 6.5 前端测试：聊天发送/回复、启停/暂停、执行记录打开历史与进行中、权限隐藏控制按钮
- [x] 6.6 参与者管理 UI：展示 owner、成员与 Agent；owner/管理员可添加/移除成员、成员变更后列表/消息实时生效；非参与者不显示频道；普通成员隐藏控制/成员管理入口

## 7. 文档、测试与后续

- [x] 7.1 文档：新增主动工作频道使用说明（目标设置、对话吸收规则、启停、执行记录、权限、参与者/多人协作）
- [x] 7.2 集成测试：创建后默认创建人+Agent；添加成员后多人共享对话→设置目标→start→思考→执行（含并行 subagent）→结果回传→交互通知→频道消息；被移除成员即时断开；暂停仍聊天；停止中止执行
- [x] 7.3 结构化日志：`channel_id`、`autonomy_agent_id`、`run_id`、`session_id`、状态转换；不记录完整正文/敏感信息
- [x] 7.4 运行 `cargo test -p actforce-core --lib`、`cargo clippy` 与 `openspec validate add-work-channel --strict`
- [ ] 7.5 后续独立变更：其他输入/输出适配器（邮件、Webhook）、多目标/多 AutonomyAgent、执行记录进一步筛选/搜索、任务依赖图
