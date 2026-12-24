# Spec Delta

## Purpose

定义主动工作频道（`channels.kind = "work"`）作为 `AutonomyAgent` 的薄适配与界面：
主时间线是用户与交互会话的对话，共享状态提供目标/规则/计划/状态，执行会话的每次运行
以只读 thread 展示实时/回放过程，控制接口负责启停与目标规则修改。

## ADDED Requirements

### Requirement: 工作频道类型与 AutonomyAgent 绑定

系统 SHALL 支持 `channels.kind = "work"`，能力声明为 `channel_messages = Allowed`、
`threads = [Public]`（仅由系统控制器创建记录）、`presentation = Workbench`、
`sections = [Settings, Agent]`。每个工作频道 MUST 与一个 AutonomyAgent 唯一绑定；
一个工作频道 MUST NOT 绑定多个 AutonomyAgent，一个 AutonomyAgent 在本变更范围内 MUST NOT
被多个工作频道复用。频道不新增任务/运行数据表：目标、规则、计划、状态与绑定 MUST 由
AutonomyAgent 状态持有；频道 `settings` 仅保存 `WorkSettings`（`thinking_interval_secs`）。

#### Scenario: 创建主动工作频道
- **WHEN** 用户提交 `POST /api/channels {kind:"work", name:"..."}`
- **THEN** 系统创建频道并创建/绑定唯一 AutonomyAgent，频道列表与 `GET /work` 均可解析该绑定

#### Scenario: 非法间隔设置
- **WHEN** 通过 `PATCH /api/channels/{id}/settings` 提交超出范围的 `thinking_interval_secs`
- **THEN** 返回 400 `invalid_settings`，配置不变

#### Scenario: 绑定缺失
- **WHEN** 工作频道找不到其绑定的 AutonomyAgent
- **THEN** `GET /api/channels/{id}/work` 返回明确错误，不静默新建第二个 AutonomyAgent

### Requirement: 频道参与者与默认集合

每个工作频道 MUST 维护参与者集合，创建时默认参与者 MUST 恰好为创建人（owner）与绑定的
Agent；Agent 以 `agent:<channel_id>` 作为常驻虚拟参与者，MUST NOT 写入用户身份表且
MUST NOT 被移除。owner 或工作区管理员 MUST 能通过
`POST/DELETE /api/channels/{id}/participants` 添加/移除其他工作区成员；被移除成员 MUST 立即
失去频道读取、发言、快照与执行记录访问。目标/规则/启停/设置/成员管理与归档删除 MUST 限
owner 或工作区管理员；普通成员 MUST 只能聊天与查看。

#### Scenario: 创建后默认只有创建人和 Agent
- **WHEN** 创建工作频道成功
- **THEN** 参与者为创建人（owner）与绑定的 Agent，工作区其他成员不在参与者中

#### Scenario: 添加与移除成员
- **WHEN** owner 添加一名工作区成员后将其移除
- **THEN** 添加后被添加者可见可聊天；移除后其后续请求被拒绝且列表不再返回该频道

#### Scenario: 普通成员不能管理
- **WHEN** 普通成员尝试添加成员、修改目标或调用 start/stop
- **THEN** 返回 403，参与者与状态不变

### Requirement: 参与者可见性与信息隔离

工作频道及其消息、`/work` 快照、thread 列表/详情、执行记录与会话查看 MUST 仅对参与者可见
（工作区管理员沿用平台管理权限），MUST NOT 沿用工作区全员可见。`GET /api/channels` MUST
按当前身份的参与关系过滤工作频道；非参与者、被移除成员的读取 MUST 按既有约定返回
404/403 且不泄露频道/执行记录/session id。可见性 MUST 通过现有频道/线程可见性扩展点实现
并继承到执行记录与实时推送；移除成员后 MUST 实时生效（后续请求与 WS 推送均不再泄露）。
新加入成员 MUST 可读取频道既有历史消息与执行记录。

#### Scenario: 非参与者不可见
- **WHEN** 非参与者请求工作频道详情、消息、`/work` 或执行记录
- **THEN** 请求被拒绝且不返回内容，`GET /api/channels` 不包含该频道

#### Scenario: 移除成员后实时失效
- **WHEN** 一名成员被移除后尝试发消息或读取，或其仍保持旧 WS 连接
- **THEN** 后续请求被拒绝，且不会再收到该频道的后续事件

#### Scenario: 新加入成员可看历史
- **WHEN** 工作区成员被 owner 添加到已有工作频道
- **THEN** 该成员可读取频道既有消息、当前状态与执行记录并参与聊天

### Requirement: 多参与者共享同一交互会话

工作频道所有人类参与者与 Agent MUST 共享同一条主时间线与同一个交互会话，MUST NOT 按成员
创建多个交互会话。人类参与者消息 MUST 携带发送者身份/显示名进入输入适配器；多个成员
短时间消息 MUST 按序或合并处理并按消息 id 幂等；Agent 回复 MUST 对所有参与者可见。
对话中修改目标/规则的请求 MUST 按源消息发送者身份鉴权，仅 owner/管理员可生效；普通成员
MUST 只能聊天与查看，不能通过聊天修改配置。v1 MUST NOT 提供成员与 Agent 的私密对话。

#### Scenario: 多成员先后发言
- **WHEN** 两名人类参与者在同一工作频道先后发送消息
- **THEN** 两条消息进入同一个交互会话并各自回应，回复对所有参与者可见

#### Scenario: 普通成员聊天改配置被拒
- **WHEN** 普通成员在聊天中要求修改目标或暂停任务
- **THEN** 交互会话可回复但不能修改配置，状态保持不变

### Requirement: 主时间线对话桥接与幂等

工作频道主时间线 MUST 只承载所有参与者与 AutonomyAgent 交互会话的对话。仅当前参与者发出的
`sender_kind = "user"` 新消息 MUST 被投递为交互会话的输入事件；交互会话的回复 MUST 以
`sender_kind = "agent"`、`sender_id = "agent:<channel_id>"` 的消息写入频道并沿用现有消息
事件。系统 MUST 对回复使用基于源消息的幂等键，重复投递 MUST NOT 产生重复回复，且 MUST NOT
因 `agent` / `system` 消息再次触发交互会话（防环）。重构/重启后 MUST 通过持久游标或去重
不重复处理已处理消息。仅交互会话可以对外写频道消息；思考/执行会话 MUST NOT 直接写主时间线
消息。

#### Scenario: 用户消息与 agent 回复
- **WHEN** 用户在工作频道主时间线发送一条消息
- **THEN** 消息写入频道并投递到交互会话，交互会话的回复以 agent 消息出现在同一时间线

#### Scenario: agent 消息不回环
- **WHEN** 写入一条 agent 或 system 消息到工作频道
- **THEN** 不会触发新的交互会话输入

#### Scenario: 重复投递幂等
- **WHEN** 同一条用户消息被输入适配器重复投递两次
- **THEN** 只产生一条对应回复消息，第二条被幂等丢弃

### Requirement: 主时间线聊天在非活跃状态仍可用

工作频道的聊天 MUST 独立于 AutonomyAgent 的主动状态：在 `paused` 与 `stopped` 状态下，
用户消息 MUST 仍可被交互会话处理并回复；暂停/停止仅停止主动思考与新执行，不阻塞对话。
交互会话 MUST NOT 在对话中承担重工具执行，且 MUST NOT 因思考或执行会话繁忙而阻塞。

#### Scenario: 暂停时仍可对话
- **WHEN** AutonomyAgent 处于 `paused` 且用户发送消息
- **THEN** 交互会话正常回复，思考会话不自动运行，执行会话不接收新指令

### Requirement: 目标、规则与状态控制接口

系统 SHALL 提供 `GET /api/channels/{id}/work` 返回 `AutonomyState` 投影快照：
`autonomy_agent_id`、`status`、`goal`、`rules`、`plan`、`thinking_interval_secs`、
`next_think_at`、`current_execution`、`revision`、`updated_at`；快照 MUST 只返回摘要，
MUST NOT 返回三个会话完整记录。系统 SHALL 提供 `PATCH /api/channels/{id}/work` 修改
`goal` / `rules`，以及 `POST /api/channels/{id}/work/start|pause|resume|stop`；修改配置与
生命周期控制 MUST 限频道 owner 或管理员并返回 403 拒绝其他身份。聊天中由交互会话触发的
目标/规则修改 MUST 按源消息发送者身份鉴权，MUST NOT 仅凭模型请求放行。

#### Scenario: 修改目标唤醒思考
- **WHEN** 管理员调用 `PATCH /api/channels/{id}/work` 设置 `goal`
- **THEN** AutonomyState 更新并唤醒思考会话，`/work` 快照与状态事件反映新版本

#### Scenario: 普通成员不能改配置
- **WHEN** 非 owner 且非管理员的成员调用 `PATCH /work` 或 `start/stop`
- **THEN** 返回 403，状态不变

#### Scenario: 对话中的权限校验
- **WHEN** 非 owner 用户在聊天中要求修改目标
- **THEN** 交互会话可以回复但不能通过工具修改配置，目标保持不变

### Requirement: 启动、暂停、恢复与停止语义

`start` MUST 将状态设为 `active`；存在 `goal` 时按 `thinking_interval_secs` 与
`next_think_at` 驱动思考会话，`goal` 为空时思考会话 MUST 保持空闲不自动唤醒。
`pause` MUST 停止主动思考与新执行指令但保留对话与记录；`resume` MUST 恢复主动状态；
`stop` MUST 取消思考调度并中止当前执行及其未完成 subagent。状态变化 MUST 持久化并可通过
`/work` 查询；`active` 且无目标时 MUST NOT 产生周期性模型调用。

#### Scenario: 无目标启动不空转
- **WHEN** `goal` 为空时调用 `start`
- **THEN** 状态变为 `active` 但思考会话不自动唤醒，直到设置目标

#### Scenario: 停止中止执行
- **WHEN** 执行运行中调用 `stop`
- **THEN** 思考调度取消、执行会话中止（含未完成 subagent），状态变为 `stopped`

#### Scenario: 恢复继续工作
- **WHEN** 在 `paused` 状态调用 `resume`
- **THEN** 状态恢复 `active`，按状态中的计划与触发条件继续主动思考/执行

### Requirement: 执行记录以只读 thread 呈现

AutonomyAgent 执行会话的每次运行 MUST 在所属工作频道创建一个只读 thread 作为执行记录，
`threads.settings.work_execution` MUST 保存 `run_id`、`autonomy_agent_id`、`session_id`、
`status`、`started_at`、`finished_at`、`directive`、`summary`、`error` 等元数据。
运行结束 MUST 更新 `settings` 并触发 `thread.update`。系统 MUST 禁止用户在工作频道手工
创建 thread、禁止向执行记录 thread 发消息，并 MUST 保护内部 `work_execution` 元数据不被
普通 thread 修改接口覆盖。当前运行中的执行 MUST 可通过 `GET /work` 的 `current_execution`
与 `running` 状态的执行记录定位。

#### Scenario: 一次执行生成一条记录
- **WHEN** 执行会话开始一次运行
- **THEN** 频道内出现一条 `locked = true` 的 thread，其 `settings.work_execution` 包含
  `run_id`、`session_id`、`status = "running"` 与指令摘要

#### Scenario: 运行结束更新记录
- **WHEN** 该执行运行结束（成功/失败/中止）
- **THEN** thread 的 `work_execution.status` 与摘要/错误更新，并广播 `thread.update`

#### Scenario: 用户不能在记录中发言
- **WHEN** 用户尝试向执行记录 thread 发送消息或手工新建 thread
- **THEN** 请求被拒绝，执行记录只读

#### Scenario: 查看当前执行
- **WHEN** 执行运行中调用 `GET /api/channels/{id}/work`
- **THEN** `current_execution` 返回 `run_id`、`thread_id`、`session_id` 与状态

### Requirement: 执行过程实时与回放复用会话能力

执行记录 MUST 关联执行会话的 `session_id` 与本次运行区间；前端 MUST 复用现有
`/stream` 的 `agent:<session_id>`、`/api/agent/{session_id}/state` 与会话记录接口展示运行中
的实时过程与结束后的回放。频道主时间线 MUST NOT 混入原始工具日志/思考日志；执行记录的
历史 MUST 可通过频道 thread 列表（含归档）查看，归档/清理策略 MUST 保留执行记录可查或
明确说明保留窗口。

#### Scenario: 打开运行中的执行记录
- **WHEN** 用户打开状态为 `running` 的执行记录 thread
- **THEN** 页面按 `session_id` 订阅实时流并显示当前执行过程

#### Scenario: 回放已结束执行
- **WHEN** 用户打开已结束的执行记录
- **THEN** 页面读取执行会话对应运行区间的内容进行回放，不依赖主时间线消息

### Requirement: 工作状态事件与同步

AutonomyAgent 的状态、目标、规则或计划变化 MUST 通过 `work.state.update` 事件提示客户端，
事件 MUST 只携带 `autonomy_agent_id`、`revision`、`status` 等低体积摘要并进入现有频道事件
同步/WS 机制；客户端收到后 MUST 重新拉取 `GET /work` 快照。事件量 MUST 合并/限频，
MUST NOT 把完整目标/计划/会话记录塞进事件。执行记录生命周期与聊天继续复用现有
`thread.create`/`thread.update`/`message.create` 事件。

#### Scenario: 状态变化推送
- **WHEN** AutonomyAgent 从 `paused` 变为 `active` 或计划发生更新
- **THEN** 频道发出 `work.state.update`，在线客户端据此刷新 `/work` 快照

#### Scenario: 断线重连恢复
- **WHEN** 客户端断线后重新同步频道事件
- **THEN** 能通过事件同步或重新拉取 `/work` 得到最新状态与当前执行

### Requirement: 生命周期、归档与重启恢复

归档或删除工作频道前 MUST 先停止并解绑其 AutonomyAgent；归档频道 MUST NOT 自动唤醒。
进程重启后系统 MUST 按绑定加载 AutonomyState 与三个会话，恢复有效的思考调度与状态；
残留 `running` 的执行记录 MUST 校正为 `interrupted` 或按恢复结果更新；对话适配器 MUST NOT
重复处理已处理输入。删除频道 MUST 级联清理执行记录 thread，AutonomyAgent 会话文件清理或
保留 MUST 遵循统一保留策略。

#### Scenario: 归档频道停止自主运行
- **WHEN** 用户归档一个处于 `active` 的工作频道
- **THEN** 系统先停止其 AutonomyAgent（取消调度、中止执行），归档后不再产生主动运行

#### Scenario: 重启后校正执行记录
- **WHEN** 进程在执行运行中重启
- **THEN** 该执行记录不再保持 `running`，被校正为 `interrupted` 或恢复后的终态，调度可继续

### Requirement: 可见性、身份与角色边界

工作频道及消息、快照与执行记录沿用参与者可见性（见「参与者可见性与信息隔离」）；
参与者成员可读取频道、快照、执行记录与聊天，修改配置、成员管理与生命周期限 owner 或工作区
管理员。对外 agent 身份 MUST 统一为 `sender_kind = "agent"` 与
`sender_id = "agent:<channel_id>"`，且只有交互会话能产生对外消息；Agent 作为虚拟参与者
展示，MUST NOT 写入用户身份表。执行会话 MUST NOT 直接写频道消息或修改目标/规则；思考会话
MUST NOT 直接对外发消息或直接改写执行会话上下文；成员 MUST NOT 通过执行记录 thread 干预
执行。原始思考/工具过程 MUST 只保留在对应会话与执行记录查看入口，不进入主时间线。

#### Scenario: 普通成员可看可聊不可控
- **WHEN** 普通成员打开工作频道
- **THEN** 可以聊天、查看状态与执行记录，但修改目标/启停等控件被拒绝/隐藏

#### Scenario: 思考会话请求对外通知
- **WHEN** 思考或执行会话需要告知用户进展
- **THEN** 通知先交给交互会话，由交互会话生成消息写入主时间线，思考/执行不直接写频道
