# Proposal

## Why

ActForce 的 AI 对话目前建立在 agent-core 时代的扁平模型上：SQLite `messages(role, content)` 加
`ChatEvent(token/step_status/done)`，QuickPI 运行时只有内存会话并从 SQLite 纯文本历史回灌。工具调用、
思考块、图片、usage、compaction、断点恢复和产出文件都无法完整表达；artifact 仅是用户附件的单文件预览，
Agent 生成的文件不可见。多 identity 的会话归属也让单用户本地产品承担了不必要的复杂度。

Pi Star 已经验证了更适合 Agent 的实现：以 v3 JSONL 会话 Entry 树为唯一事实来源，持久化 QuickPI/PI
harness 的 `Session`，事件只作为增量投影，前端从文件读取 transcript；artifact 结合工具写入与每轮
fodelta checkpoint 聚合；单用户本地模型无需 identity 作用域。ActForce 与 Pi Star 使用同源的 Rust
agent harness 能力，具备直接对齐的条件。

## What Changes

- **对话数据模型重构**：AI 会话改为 pi v3 JSONL 会话文件（Entry 树 + lane/leaf），id 即会话 id；
  消息使用 `quickpi-agent` 的结构化 `AgentMessage`（text/image/thinking/toolCall/toolResult/custom 等）；
  移除现有 `messages` / `conversations` 表及旧 chat 协议，不做旧数据迁移或兼容。
- **QuickPI 运行时持久化**：以持久化 `SessionRepo` 运行 `AgentHarness`，删除 `InMemorySessionRepo` 与
  SQLite `hydrate`；补齐结构化事件、队列/steer/follow-up、compaction、retry、abort、工具中断修复和
  重连快照；保留并完善 codemod、MCP、subagent profile 能力。
- **agent-core 兼容层**：保留 agent-core 作为第二引擎，通过统一引擎适配层把步骤事件与文本输出写入同一
  会话数据结构并投影为兼容的简单过程事件；引擎选择记录在会话 Entry 中，运行中锁定。
- **单用户本地模型**：AI 会话、项目、上传、文件与 artifact 链路去除 identity/JWT 作用域，参考 Pi Star
  单用户模型；频道/连接器/客服等现有子系统不在本次改造范围。
- **前后端事件与状态分层**：复用单 WebSocket 流总线（agent 会话 channel + sessions:status）承载结构化
  agent 事件与 seq/resume；会话读取走 REST 快照 + `tail/before` 分页；前端移植 streaming-message、
  session-state、message keys/display 等逻辑，保留 ActForce 现有视觉布局与组件风格。
- **Artifact 与每轮 checkpoint**：引入 fodelta 适配做每轮工作区比对，记录 `actforce:checkpoints`
  custom entry 与每轮改动文件；服务端聚合工具写入 + checkpoint + 引擎产出的 artifact 列表，前端保留
  现有右侧 Artifact 预览面板并增加会话 artifact 列表、轮次文件 chips；**不实现 artifact 内 diff 展示**。
- **简化展示**：思考与工具处理过程收拢为单一的「处理过程」折叠区（摘要 + 简略步骤/思考预览），
  不照搬 Pi Star 的完整 process fold、notices、trace、minimap 等重展示。
- **明确不做**：旧数据迁移、旧 WS/API 双写兼容、多用户/多 identity 会话权限、artifact diff 查看器、
  编辑器/终端/Git 面板、Node PI 双后端、频道子系统重构。

## Capabilities

### New Capabilities

- `session-model`: v3 JSONL 会话存储、Entry 树、会话元数据/索引、单用户会话 API。
- `agent-runtime`: 持久化 QuickPI harness、结构化事件与命令、agent-core 兼容引擎、codemod/MCP/subagent
  profile、恢复与队列。
- `chat-transcript-ui`: 结构化 transcript 状态层、增量流渲染、历史分页、简化的思考/处理过程展示。
- `artifacts-checkpoints`: fodelta 每轮 checkpoint、artifact 聚合 API、轮次文件与右侧 artifact 列表
  （无 diff 展示）。

## Impact

- Rust：新增会话存储/索引、运行时与事件协议、checkpoint/artifact 模块；移除旧 chat/messages 数据层；
  QuickPI 运行时与工具扩展接入持久化会话。
- 数据库：移除 `conversations` / `messages`；`projects` 等改为单用户；不做历史回填。
- 前端：重写会话数据层与 WS 订阅，保留 ChatPage/ChatSidebar/Thread/ArtifactPane/FilePreviewPane 的
  视觉与交互框架；新增简化处理过程与会话 artifact 列表；更新 API 封装与文案。
- 桌面/发行：需随包提供 fodelta 可执行文件（或固定发现路径），保持 `ACTFORCE_DATA_ROOT` 下的会话、
  skills、缓存与附件目录布局。
