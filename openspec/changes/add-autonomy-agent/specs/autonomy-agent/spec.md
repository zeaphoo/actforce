# Spec Delta

## Purpose

定义一个 AutonomyAgent 的结构与行为：一个自主 Agent 固定包含三个 QuickPI runtime / session
（交互会话、思考会话、执行会话），通过共享状态与事件路由协作，分别负责对外响应、按目标主动
思考探索、执行任务（可调用多个 subagent）。

## ADDED Requirements

### Requirement: AutonomyAgent 由三个隔离的会话组成

一个 AutonomyAgent MUST 拥有独立的 `agent_id`、共享持久状态以及三个独立的 QuickPI runtime /
session：交互会话、思考会话、执行会话。三个 session MUST 使用不同 session id 与各自的
transcript/上下文，MUST NOT 合并进同一个 session。默认只有一个执行会话，执行并行通过该会话
调用多个 subagent 完成。三个会话 MUST 共享同一份 AutonomyState。

#### Scenario: 创建 AutonomyAgent
- **WHEN** 创建 AutonomyAgent 并配置模型/工具
- **THEN** 系统生成三个不同 session id 并记录在状态中，分别为交互、思考、执行角色

#### Scenario: 上下文隔离
- **WHEN** 执行会话产生大量工具输出
- **THEN** 交互会话与思考会话的上下文不包含这些原始输出，只能通过状态摘要或按需查询获取

### Requirement: 交互会话负责响应外部输入

交互会话 MUST 接收用户问题、邮件、外部消息及 API 输入并在独立运行槽中及时回应，MUST NOT
承担重型工作工具执行。交互会话 MUST 读取共享状态与最近摘要来回答；新需求/规则变化 MUST
写入共享状态并唤醒思考会话。交互会话 MUST NOT 因思考或执行会话正在运行而阻塞。

#### Scenario: 执行中用户提问
- **WHEN** 执行会话正在运行且用户发来问题
- **THEN** 交互会话立即基于最新共享摘要回应，不等待执行会话结束

#### Scenario: 用户提出新规则
- **WHEN** 用户要求修改目标或补充规则
- **THEN** 交互会话记录需求/规则到共享状态并触发思考会话唤醒，同时回复用户已确认

### Requirement: 思考会话按目标主动思考与探索

思考会话 MUST 仅在存在任务目标且收到事件或定时唤醒时运行；目标为空时 MUST 保持空闲，MUST NOT
自动循环消耗模型调用。思考会话负责规划、拆解、探索、调整任务并产出执行指令或外部通知请求；
MUST NOT 直接执行重量级生产操作、MUST NOT 直接对外回复。每次唤醒必须有事件、输入或定时器
来源，并 MUST 在结束时安排下一次唤醒或保持空闲。

#### Scenario: 无目标不主动运行
- **WHEN** AutonomyAgent 的 `goal` 为空
- **THEN** 思考会话保持空闲，不因定时器自动调用模型

#### Scenario: 目标触发的主动规划
- **WHEN** 设置或更新 `goal` 后
- **THEN** 思考会话被唤醒，读取目标/规则/近期摘要，更新计划并产出下一步执行指令或安排下一次思考

### Requirement: 执行会话执行任务并调度多个 subagent

执行会话 MUST 只接受来自控制器/思考会话的执行指令与运行中调整，按指令调用工具完成工作；
可以调用多个 QuickPI subagent 并行处理子任务，并使用批量查询/终态事件能力跟进。执行会话
MUST NOT 直接响应用户/外部输入、MUST NOT 修改目标与规则；执行结束 MUST 将结果、错误或阻塞
写入共享状态并触发思考会话。每个 AutonomyAgent 默认仅有一个执行会话，同一时刻最多一个主动
执行 turn。

#### Scenario: 执行中并行调用 subagent
- **WHEN** 思考会话下发需要多个并行子任务的执行指令
- **THEN** 执行会话在一个执行 turn 内调用多个 subagent 执行，并通过批量轮询或终态事件收集结果后再结算

#### Scenario: 执行结束唤醒思考
- **WHEN** 执行会话完成或阻塞
- **THEN** 结果摘要写入共享状态，思考会话被唤醒决定下一步或通知交互会话

#### Scenario: 执行会话越权被拒绝
- **WHEN** 执行会话试图直接向外部输入源回复或修改目标/规则
- **THEN** 该操作被拒绝或不可用，执行结果仍按正常结果回写

### Requirement: 共享状态与版本化写入

AutonomyAgent MUST 持久化共享状态，至少包含目标、规则、计划、执行摘要、交互摘要、三个
session id、状态、下一次思考时间与版本号。所有状态写入 MUST 经控制器并按版本串行化；
角色 MUST 只能写自己职责范围内的字段。共享状态 MUST 支持重启后恢复。

#### Scenario: 并发写入冲突
- **WHEN** 交互会话与思考会话近乎同时提交状态更新
- **THEN** 控制器按版本串行合并，不丢失任一方更新，过期版本写入被拒绝或重试

#### Scenario: 字段权限
- **WHEN** 执行会话尝试直接将 `goal` 或 `rules` 写入共享状态
- **THEN** 写入被拒绝，命令结果提示无权限

### Requirement: 事件路由与输入输出边界

系统 MUST 通过统一的控制器事件路由连接三个会话与输入/输出适配器：外部输入只进入交互会话；
交互会话的需求更新可唤醒思考会话；思考会话的执行指令唤醒执行会话；执行结果唤醒思考会话；
思考/执行的通知请求发给交互会话，由交互会话通过输出适配器对外发送。输入输出适配器只做协议
转换，MUST NOT 直接向思考或执行会话注入外部消息。

#### Scenario: 外部消息进入
- **WHEN** 输入适配器收到一条外部消息
- **THEN** 事件只被路由到交互会话处理，思考与执行会话不会同时收到原始消息

#### Scenario: 请求对外通知
- **WHEN** 思考会话产出需要告知用户的阶段进展
- **THEN** 控制器把通知请求交给交互会话，由交互会话生成对外回复并经输出适配器发送

### Requirement: 生命周期与停止/恢复

AutonomyAgent MUST 支持 `active`、`paused`、`stopped` 状态。`paused` MUST 停止思考定时唤醒与
新的执行指令，交互会话仍可响应与记录需求；`stopped` MUST 取消思考调度并 abort 当前执行
（默认同时停止其未完成 subagent）；`resume` MUST 从持久状态继续。启动或重启时必须能从共享
状态恢复三个 session 引用、调度与未完成事件，且不重复派发已处理事件。

#### Scenario: 暂停后仍可对话
- **WHEN** AutonomyAgent 处于 `paused` 且用户发消息
- **THEN** 交互会话仍正常回应并记录需求，思考会话不自动运行，执行会话不接收新指令

#### Scenario: 停止中止执行
- **WHEN** 收到停止控制
- **THEN** 思考定时取消、执行会话 abort（默认停止未完成 subagent）、状态更新为 `stopped`

#### Scenario: 重启恢复
- **WHEN** 进程重启后重新加载 AutonomyAgent
- **THEN** 读取持久状态与三个 session，恢复有效调度与待处理事件，不重复发送已经处理的事件

### Requirement: 成本与自循环护栏

系统 MUST 对三个角色的运行施加 turn/超时/预算与并发上限；思考唤醒 MUST 有最小间隔或退避，
无事件且无定时器时 MUST NOT 自触发；执行会话 MUST 单飞；连续失败或无进展时 MUST 降低主动
思考频率或暂停并通知交互会话。多个短窗口事件 MAY 合并为一次唤醒，但 MUST NOT 丢失事件。

#### Scenario: 防自循环
- **WHEN** 思考会话一次唤醒结束且没有新事件、没有下一个定时器
- **THEN** 不立即再次唤醒自己，保持空闲

#### Scenario: 连续失败退避
- **WHEN** 执行会话连续多次失败或超时
- **THEN** 思考唤醒间隔增大或自动暂停，交互会话收到失败摘要
