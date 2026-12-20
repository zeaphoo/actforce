# session-model Specification

## Purpose
TBD - created by archiving change align-chat-with-pi-star. Update Purpose after archive.

## Requirements

### Requirement: 会话以 v3 JSONL Entry 树为唯一事实来源
ActForce SHALL 将每个 AI 会话持久化为 `<ACTFORCE_DATA_ROOT>/agent/sessions` 下的 pi v3 JSONL
文件，会话 id MUST 作为文件头与会话 API 的标识；消息 MUST 使用结构化 `AgentMessage`
（text/image/thinking/toolCall/toolResult/custom 等），会话级模型、思考等级、工具选择与引擎选择
MUST 以 entry 形式写入同一文件。

#### Scenario: 结构化消息往返
- **WHEN** QuickPI 运行完成一次包含文本、思考与工具调用的对话
- **THEN** 重新打开该会话时 MUST 从会话文件恢复同样的结构化消息、entry ids 与工具结果对应关系

#### Scenario: 重启后恢复上下文
- **WHEN** 服务进程重启后用户继续向已有会话发送消息
- **THEN** 引擎上下文 MUST 来自会话文件而非 SQLite 纯文本历史，且不需要 `hydrate` 步骤

### Requirement: 单用户会话与项目 API
AI 会话、项目、上传、文件、artifact 与 agent 命令接口 SHALL 不依赖 identity 或 JWT 作用域；
`projects` MUST 为单用户表且全局最多一个默认项目；频道/客服/连接器子系统 MAY 保留现有 identity
实现不变。

#### Scenario: 无 identity 创建会话与项目
- **WHEN** 客户端不携带 `X-Identity-Id` 或 JWT 请求会话、项目、上传和 artifact 接口
- **THEN** 服务端 MUST 按本地单用户语义正常处理

### Requirement: 旧对话数据与接口移除
本次改造 SHALL NOT 迁移旧 `messages`/`conversations` 数据；新迁移 MUST 删除旧对话表与旧 chat
WS/API 路由，且 MUST NOT 保留双写或兼容协议。

#### Scenario: 旧路由不可用
- **WHEN** 客户端请求旧 `/api/chat/ws` 或旧 `/api/chat/conversations` 接口
- **THEN** 服务端 MUST 返回不存在/不支持，而不是继续读写旧模型
