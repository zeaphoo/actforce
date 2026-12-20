# chat-transcript-ui Specification

## Purpose
TBD - created by archiving change align-chat-with-pi-star. Update Purpose after archive.

## Requirements

### Requirement: 前端 transcript 状态与流式渲染分层
前端 SHALL 使用独立的状态 reducer 处理结构化 transcript（消息、entry ids、工具结果去重、运行
phase、compaction 状态），并使用独立 streaming store 处理 `assistantMessageEvent` 增量；MUST 替换
旧 `threadStore` 的 1 秒文本批处理、内存字符串 snapshot 与 `done` 后整页 reload。

#### Scenario: 流式工具结果替换
- **WHEN** 同一个 `toolCallId` 先出现运行中结果再出现权威 `toolResult`
- **THEN** transcript MUST 只保留一张对应的最终工具结果卡片且不重复追加

#### Scenario: 用户消息落盘确认
- **WHEN** 用户发送消息而运行时初始化失败
- **THEN** 客户端 MUST 将文本与附件恢复回 composer，而不是留下无回复的乐观气泡

### Requirement: 保留现有视觉并简化处理过程
前端 SHALL 保留 ActForce 现有 ChatPage/ChatSidebar/Thread/ArtifactPane/FilePreviewPane 的布局与
视觉风格；助手思考与工具处理过程 MUST 合并为单一的「处理过程」折叠区，流式时显示紧凑状态，结束后
默认折叠为摘要，展开显示简略步骤与思考预览；MUST NOT 在本期引入完整 process fold、notice 体系或
trace/minimap UI。

#### Scenario: 工具运行与完成展示
- **WHEN** QuickPI 流式执行多个工具并给出最终回答
- **THEN** 界面 MUST 在最终回答前显示简洁处理过程摘要，展开可见工具名/摘要/状态，结束后自动折叠

### Requirement: 历史分页与乐观会话创建
前端 SHALL 在首次发送时创建会话文件，点击新建仅进入草稿态；读取会话 MUST 支持分页加载更早消息并
保持阅读位置，会话列表 MUST 通过 `sessions:status` 推送更新。

#### Scenario: 加载更早历史
- **WHEN** 用户向上滚动触发加载更早消息
- **THEN** 新消息 MUST 前置到 transcript 且当前可见消息位置保持稳定
