# Proposal

## Why

pi-star 最新提交 `877aa3d` 修改了聊天回合「处理过程」（process details）的实时交互：

- 发送后从等待阶段起就渲染带边框的处理过程组，而不是等第一步/首个 token 到达才出现边框；
  等待反馈不再是一条会先裸显示、随后被突然出现的外框包裹的独立状态行。
- 处理过程组标题同时显示 spinner、当前阶段（等待模型、正在响应、压缩上下文、排队消息等）与
  持续走动的耗时；阶段和流式正文、后续步骤都留在同一外框内，composer 位置不跳动。
- 「只看最近几步」peek 控件的显示门槛改为按消息步数（messageCount >= 4），3 条消息及以内
  不再显示控制；已保存的 peek 状态在短回合上按展开显示。

ActForce 的 `ChatWindow`/`Thread` 已移植较早期的 process fold 实现，但还没有这三个改动：当前
等待态虽然会占位显示边框，但阶段回退文案固定为 `chat.processing.running`、没有实时 ticking 耗时、
空正文区仍渲染空 margin，流式回答仍渲染在边框外；peek 门槛仍按 stepCount；且缺少 `chat.responding`
阶段文案。需要按 pi-star 当前行为重新对齐聊天处理过程 UI，同时保持 ActForce 既有结构化 transcript、
折叠状态持久化、历史分页与回答渲染布局。

## What Changes

- **等待态即出现带边框的 live 处理过程组**：发送后用户消息下方立即渲染与已完成回合同一 key、同一
  边框样式的 process details 组；标题显示 spinner、实时阶段与 elapsed；无步骤/无流式正文时不渲染
  空 body 区（无空 margin/空框高度）；一旦出现步骤或流式回答，body 在同一外框内出现。
- **同一外框承接等待、步骤与流式回答**：live 回合的流式回答（thinking/text 等 `StreamingReply`
  等价物）在活动期间渲染在该 process 组 body 内，随折叠/peek 一起收敛，不再裸落在边框外；回合
  完成落盘后仍按现有契约将最终回答拆分到折叠区下方（保持 `chat-transcript-ui` 既有最终回答分离
  语义）。
- **实时阶段与耗时**：live 阶段采用 `phaseLabel(agentPhase, t, isCompacting, queuedCount)`，在
  `agentRunning || isCompacting || isStreaming` 时按顺序回退：
  `streamingReply ? chat.responding : chat.waitingModel`；标题增加独立的每秒 tick elapsed 组件，
  从 anchor 用户消息时间戳（无则 `startedAt`/发送时刻）起算，不足 1 秒不显示，完成后停止计时；
  `chat.responding` 补入中英文文案。
- **Peek 门槛按消息数**：处理过程「只看最近几步」/底部 pill 依据 `messageCount >= 4` 显示；
  3 条消息及以内隐藏控制且已存 peek 状态按展开渲染；标题副文本仅在 messageCount > 0 等有内容时显示。
- **折叠/挂载稳定性**：live 组在获得 canonical entry id、回合完成落盘、历史前置等场景保持同一
  key 不重挂载，折叠状态与滚动锚点不丢失；跟随尾部时活动回合 live 折叠保持贴底，完成后回落常规
  头部/点击控件锚点。
- **测试与文案**：新增纯逻辑/状态断言与组件/源码级回归测试（按 ActForce 现有 Node 测试风格），
  补齐 `en` / `zh` `chat.responding` 文案，更新 `docs/agents/chat` 类文档（如仓库存在）与
  `CHANGELOG.md`。

## Capabilities

### New Capabilities

- `chat-live-process`: 聊天活动回合从等待态起的处理过程组边框、实时阶段/耗时、流式回答归属、
  peek 消息数门槛、折叠/挂载稳定性与可访问性/文案契约。

### Modified Capabilities

- `chat-transcript-ui`: 现有「处理过程折叠区 + 最终回答拆分」语义在活动回合期间扩展为流式回答
  留在同一 live 外框内，完成后仍回到最终回答在折叠区显示之外的展示；既有折叠状态持久化与历史
  分页行为保持兼容。

## Impact

- **前端**：`web/src/components/chat/ProcessFold.jsx` 增加 `liveSince`/`hasBody`/消息数门槛与
  `LiveElapsed`；`web/src/components/Thread.jsx` 调整 live 回合渲染顺序/阶段回退/流式回答放入
  process 组、`processGroupKey` 稳定键与 `liveSince`/`hasBody` 计算；`web/src/lib/agent/` 可抽离
  纯逻辑 helper 并补 Node 测试；`web/src/locales/en.js`、`zh.js` 增加文案。
- **兼容性**：不改变已完成回合的最终回答拆分布局、不改 transcript 数据结构、不改历史分页与折叠
  localStorage 键/语义；不改变 ActForce 视觉 token 与既有消息渲染/工具卡片/思考块组件。
- **明确不做**：不移植 pi-star 的 family usage 事件化改造（ActForce 当前没有该家族用量界面）、
  不重做 ChatWindow 文件结构或消息虚拟化策略、不改变 `chat-transcript-ui` 既有最终回答分离契约。
