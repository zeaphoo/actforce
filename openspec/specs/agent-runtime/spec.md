# agent-runtime Specification

## Purpose
TBD - created by archiving change align-chat-with-pi-star. Update Purpose after archive.

## Requirements

### Requirement: QuickPI 运行时绑定持久化会话
QuickPI 运行时 SHALL 直接以持久化 `SessionRepo` 驱动 `AgentHarness`，MUST 不再使用
`InMemorySessionRepo` 与基于 SQLite 纯文本历史的 `hydrate`；运行 SHALL 支持 prompt、steer、
followUp、abort、compact、模型/思考/工具设置、compaction 期间 prompt 暂停排队以及进程重启后的
中断工具修复。

#### Scenario: 运行中排队与压缩暂停
- **WHEN** 会话正在运行或正在手动 compaction
- **THEN** 新的 steer/follow-up/prompt MUST 按队列或 parked 规则处理并在条件满足后继续，而不是丢弃
  或直接写坏历史

#### Scenario: 中断恢复
- **WHEN** 进程在工具调用未返回时退出后重新打开会话
- **THEN** 系统 MUST 在会话文件中补齐 interrupted toolResult 并把会话显示为可继续状态

### Requirement: 结构化事件协议与流总线
服务端 SHALL 通过 `agent:<sessionId>` 流通道发送结构化事件（`agent_start`、`message_start/update/end`、
`tool_execution_*`、`turn_start/end`、`agent_end`、`agent_settled`、`prompt_done`、`prompt_error`、
`retry_scheduled`、`compaction_*`、`turn_checkpoint`），其中 `agent_end` 只表示 agent loop 结束，
整轮命令结算 MUST 依次发送 `prompt_error`（有错误时）→ `agent_settled` → `prompt_done` →
`turn_checkpoint`；MUST 支持 seq 游标恢复与 gap 后快照重拉；会话读取 MUST 支持 `tail/before` 分页与
`deferThinking/deferMedia`。

#### Scenario: 断线重连一致性
- **WHEN** 浏览器在运行中断线并在之后重新订阅 agent 通道
- **THEN** 客户端 MUST 能以会话快照与 seq 恢复一致的 transcript，不重复或丢失消息

### Requirement: agent-core 兼容引擎
ActForce SHALL 保留 agent-core 作为第二引擎，通过统一引擎适配层写入同一 v3 会话结构并投影标准
结构化事件；会话引擎选择 MUST 记录在 `actforce:backend` entry 中，运行中不可切换。

#### Scenario: agent-core 会话落盘与展示
- **WHEN** 用户选择 agent-core 引擎并完成一次带步骤的对话
- **THEN** 会话文件 MUST 包含用户/助手消息与 `actforce:process` 记录，前端 MUST 能历史回放并简化展示

### Requirement: codemode、MCP 与 subagent profile
运行时 SHALL 支持 codemode 嵌套工具调用事件裁剪、MCP 工具注入与会话工具选择、以及基于 profile 的
子代理会话（`parentSession` header、状态/结果 custom entries、`Agent`/`get_subagent_result`/
`stop_subagent`/`resume`）。

#### Scenario: 子代理会话归属
- **WHEN** 模型通过 Agent 工具启动子代理
- **THEN** 子会话 MUST 关联父会话并在结束后持久化状态/结果，非父会话对其操作 MUST 被拒绝
