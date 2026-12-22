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

### Requirement: 助手思考块与消息头对齐 pi-star
前端 SHALL 保留 ActForce 既有 ChatPage/ChatSidebar/Thread/ArtifactPane/FilePreviewPane 的布局、
附件、Markdown 回答渲染与主题；助手思考块 MUST 以可折叠卡片渲染，包含首个非空行预览、完整内容
延迟加载（`deferred` 通过会话 thinking 接口按需获取）、逐块耗时与设置页「默认展开」偏好。助手
消息头 SHALL 解析并显示模型展示名（无模型信息时不渲染空标签），流式期间按 CJK 每字约 1 token、
其他字符约 4 字符 1 token 更新估算 token 数，并在超过 0.5 秒后显示阈值配色的 t/s；完成后 MUST
显示 usage（输入/输出/缓存读/缓存写）以及未被 process fold 重复展示的 turn/消息耗时。

#### Scenario: 流式估算与完成统计
- **WHEN** 助手消息正在流式输出并随后完成
- **THEN** 消息头 MUST 在流式时更新估算 token 数与 t/s，完成后隐藏流式估算并显示 usage 统计与耗时

#### Scenario: 思考块延迟加载与默认展开
- **WHEN** 历史消息中的思考块被延迟加载且用户开启默认展开偏好
- **THEN** 展开思考块时 MUST 按需请求完整思考内容，并保留逐块耗时显示

### Requirement: process fold 三态与最终答案拆分
前端 SHALL 将助手思考、文本、工具调用、bash、agent-core process、compaction 与图片过程块归入
「处理过程」折叠区，最终回答从末尾文本/图片块拆分显示在折叠区之外；折叠区 MUST 支持
`collapsed`/`expanded`/`peek` 三态（peek 展示固定高度内的最近步骤），将用户选择按会话+turn
持久化到 localStorage（含临时 live key 到 canonical entry id 的迁移），运行中的 live turn 默认
展开、结束后按记忆或默认折叠，定位/搜索 reveal 时展开；展开/折叠/peek 切换 MUST 保持阅读锚点
稳定（滚到底部时保持贴底，否则保持被点击控件或原位置）。

#### Scenario: 折叠状态持久化与迁移
- **WHEN** 读者在 live turn 选择 peek 后该 turn 获得 canonical entry id 并重新挂载
- **THEN** peek 选择 MUST 迁移并保留，而不会被默认展开覆盖

#### Scenario: 折叠时保持阅读位置
- **WHEN** 读者在非底部位置折叠或展开 process fold
- **THEN** 页面 MUST 锚定原控件/位置滚动，而不跳回顶部或底部

#### Scenario: 最终回答与过程分离
- **WHEN** 助手消息末尾给出最终文本或图片且前面有工具调用/思考
- **THEN** 最终文本/图片 MUST 在折叠区下方渲染，过程前缀 MUST 在折叠区内渲染

### Requirement: 历史分页与乐观会话创建
前端 SHALL 在首次发送时创建会话文件，点击新建仅进入草稿态；读取会话 MUST 支持分页加载更早消息并
保持阅读位置，会话列表 MUST 通过 `sessions:status` 推送更新。

#### Scenario: 加载更早历史
- **WHEN** 用户向上滚动触发加载更早消息
- **THEN** 新消息 MUST 前置到 transcript 且当前可见消息位置保持稳定
