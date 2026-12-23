# Spec Delta

## Purpose

补充 ActForce 聊天活动回合处理过程 UI 与 pi-star 当前行为对齐的契约：从等待阶段开始出现带边框的
live 处理过程组、实时阶段/耗时、流式回答归属、peek 消息数门槛与折叠/挂载稳定性；已完成回合的
最终回答拆分契约保持不变。

## ADDED Requirements

### Requirement: 等待阶段即渲染带边框的 live 处理过程组

活动回合（live tail）在发送后、尚无任何 assistant entry、过程步骤或流式 token 时 SHALL 立即渲染
带边框的 process details 组，标题 MUST 显示 spinner 与当前实时阶段（等待模型、正在响应、运行工具/
命令、压缩上下文、排队消息等）；`hasBody=false` 时 MUST NOT 渲染空 body 容器/空 margin。一旦出现
过程步骤或流式回答，body MUST 在同一外框内出现，等待反馈 MUST NOT 作为独立裸行先出现再被新边框
包裹，composer 位置 MUST 保持稳定。

#### Scenario: 发送后等待阶段立即出现边框
- **WHEN** 用户发送消息后模型尚未返回任何步骤、工具调用或文本 token
- **THEN** 用户消息下方 MUST 立即出现与已完成回合同样式的带边框 process 组，标题显示 spinner、
  「等待模型」或「压缩/排队」等当前阶段，不渲染空 body 区，composer 不移动

#### Scenario: 步骤或流式文本到达仍在同一外框
- **WHEN** 等待后第一个过程步骤、思考块或流式文本到达
- **THEN** 步骤与流式内容 MUST 出现在同一 process 组边框内，外框不重挂载，等待反馈不残留为重复行

#### Scenario: 等待态无阶段且无内容不渲染空组
- **WHEN** 回合已非活动状态且没有过程项/消息/时长
- **THEN** 组件 MUST 返回空而不是渲染空边框

### Requirement: 实时阶段与 ticking 耗时

live 处理过程组标题 SHALL 显示 spinner、实时阶段与从 anchor 用户消息时间戳（缺失时回退
`startedAt`/发送时刻）起算的耗时；耗时 MUST 每秒更新、等宽数字，不足 1 秒 MUST NOT 显示，回合
不再活动或组件卸载 MUST 停止计时。阶段计算 MUST 传入 compaction/queued 状态，并在缺少 phase 时
按 `streamingReply ? chat.responding : chat.waitingModel` 回退；`chat.responding` MUST 提供中英文
文案，不得回退到旧的通用 `chat.processing.running`。

#### Scenario: 耗时每秒跳动
- **WHEN** live 回合处于等待/响应状态超过 1 秒
- **THEN** 标题 MUST 显示实际经过时间并每秒更新；不足 1 秒不显示；回合结束或组件卸载后不再更新

#### Scenario: 阶段文案切换
- **WHEN** live 回合处于等待模型、正在响应、运行工具/命令、压缩上下文或存在排队消息
- **THEN** 标题 MUST 显示对应阶段文案（含 compaction/queued 参数与 `chat.responding` 回退），
  并保留 spinner 与无障碍名称中的阶段信息

### Requirement: 流式回答归属 live 处理过程组

活动回合的流式回答（thinking/text/工具等）在活动期间 SHALL 渲染在 live process 组 body 内并随
折叠/peek 一起收敛，MUST NOT 裸落在边框外；回合完成后 MUST 按既有 `chat-transcript-ui` 契约将
最终回答拆分显示在折叠区之外，且不重复渲染两份回答。live 与 settled 组 MUST 使用稳定一致的 key，
在回合落盘获得 canonical id 或历史前置时不重挂载、不丢失折叠状态与阅读位置。

#### Scenario: 活动期间折叠不丢流式回答
- **WHEN** 读者在 live 回合折叠或切换 peek
- **THEN** 流式回答 MUST 保持在同一 process 组边框内收起/滚动，不脱离边框，完成后最终回答落到
  折叠区下方一次

#### Scenario: 落盘过渡不重挂载
- **WHEN** live 回合持久化获得正式 entry id 或页面加载更早历史导致锚点变化
- **THEN** process 组 MUST 保持同一挂载 key/折叠状态，已存 peek/expanded 选择与滚动锚点不丢失

### Requirement: Peek 控制按消息数门槛

处理过程「只看最近几步」/底部 pill 控件 SHALL 仅在 `messageCount >= 4` 时显示；3 条消息及以内
MUST 隐藏上下控件，已保存的 peek 状态 MUST 按展开渲染；标题消息计数仅在 `messageCount > 0` 时
显示，不显示 "0 messages"；标题/无障碍名称继续包含工具数、耗时与缓存未命中等有效信息。

#### Scenario: 短回合隐藏 peek 控件
- **WHEN** 回合的 `messageCount` 为 3 或更少（即使 blocks/stepCount 较多）
- **THEN** 标题与底部 MUST 不显示 peek 控件，已存 peek 状态按 expanded 渲染

#### Scenario: 长回合显示并按消息数判断
- **WHEN** 回合的 `messageCount` 达到 4 或更多
- **THEN** 控件 MUST 显示并可在 expanded/peek 间切换；等待态消息数为 0 时标题只显示 live 阶段与
  耗时，不显示 0 条消息

### Requirement: 可访问性与主题兼容

live 处理过程组 SHALL 复用 ActForce 现有主题 token 与 ProcessFold 边框/圆角样式，不引入字面色值；
标题按钮 `aria-label` MUST 合并 process details、live 阶段与统计信息，折叠状态使用 `aria-expanded`
且保持键盘可达；elapsed 变更不打断焦点；三个主题（浅色/深色/现有自定义主题）下边框、spinner、
阶段文字与耗时对比可读。

#### Scenario: 键盘与读屏
- **WHEN** 读者用键盘聚焦 live 处理过程组标题并展开/折叠
- **THEN** `aria-expanded`、无障碍名称中的 live 阶段与统计 MUST 同步更新，焦点不丢失

#### Scenario: 主题与窄屏
- **WHEN** 在浅色/深色/窄屏下显示 live 处理过程组
- **THEN** 边框/文字/耗时 MUST 来自主题 token、无横向溢出，长阶段文本与耗时不会互相挤压截断到不可读
