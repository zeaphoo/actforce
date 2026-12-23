# Design

## Context

ActForce 在 `cba5394` / `ffc941f` 后已将聊天迁移到 v3 JSONL 会话与结构化 transcript，并移植了
pi-star 的 process fold（`web/src/components/chat/ProcessFold.jsx` + `web/src/lib/agent/process-fold.js`）。
当前实现已具备：三态折叠（collapsed/expanded/peek）、按 `session:turn` 持久化、live key 迁移、
锚点滚动、思考块、工具卡片、最终回答拆分。

与 pi-star `877aa3d` 之后的 `ChatWindow/ProcessDetailsGroup` 对比，仍存在以下差异：

- `Thread.jsx` 的 `showProcess` 已会在活动且无回答时渲染 ProcessFold 占位，但 `ProcessFold`：
  - 没有 `liveSince` / `LiveElapsed`，标题无实时耗时；
  - `showPeek` 使用 `resolvedStepCount >= 4`（pi-star 改为 `messageCount >= 4`）；
  - 文档注释仍写 steps 门槛；`visible` 时无条件渲染 body 容器，等待态产生空内容与 `marginTop: 8`；
  - live 阶段回退使用 `chat.processing.running`，没有 `chat.responding` 与 compaction/queued
    参数。
- `Thread.jsx` 构建 live tail 时，最终流式 assistant 消息被 `buildGroups` 放入 `finalAnswer`，
  渲染在 ProcessFold 外部的 `AssistantAnswer` 中；活动期间折叠/peek 处理过程时流式回答不受边框
  约束。pi-star 将 `streamingReply` 作为 process 组 body 的最后一个元素渲染，并用
  `streamingInsideProcessGroup` 避免在下方重复渲染，落盘后再回到最终回答位置。
- ActForce 尚无 `chat.responding` 文案。

## Goals / Non-Goals

**Goals**

- 发送后立即出现带边框的 live 处理过程组，等待阶段只显示标题（spinner + 阶段 + elapsed），
  步骤/流式回答出现后同一外框内展开 body；composer 不跳动。
- live 阶段/耗时准确：等待模型、正在响应、运行工具/命令、压缩上下文、排队消息；elapsed 每秒跳动，
  完成后停止。
- 流式回答在活动期间属于 live process 组，折叠/peek 不会让它掉出边框；完成后仍按现有契约放在
  折叠区下方。
- peek 门槛按 messageCount（3 条及以内隐藏控制），折叠状态与挂载 key 在回合落盘/历史分页时稳定。
- 保持 ActForce 视觉 token、无障碍（aria-label/aria-live/role）、中英文文案与现有 Node 测试体系。

**Non-Goals**

- 不改变最终回答拆分规则、消息数据结构、历史分页与折叠持久化键。
- 不移植 family usage 事件化改造或会话统计面板。
- 不重做 ActForce 的 ProcessFold 组件拆分/样式体系；不引入 pi-star 的 CSS 变量。
- 不做浏览器端虚拟化/渲染窗口策略改动。

## Decisions

### D1. Live 处理过程组渲染条件与 `hasBody`

在 `Thread.jsx`（或等价当前组件）对 live tail（`isLiveTail`）计算：

```text
livePhase = (agentRunning || isCompacting || isStreaming)
  ? phaseLabel(agentPhase, t, isCompacting, queuedCount)
    ?? t(streamingReply ? 'chat.responding' : 'chat.waitingModel')
  : undefined
liveSince = anchor 用户消息 timestamp（数字） ?? thread.startedAt ?? Date.now()
hasLiveBody = liveProcessViews.length > 0 || Boolean(streamingReply)
```

当 `livePhase || hasLiveBody` 时渲染带边框 `ProcessDetailsGroup`（即使还没有 assistant entry、
steps 或流式 token），传 `live`、`liveStep={livePhase}`、`liveSince`、`hasBody={hasLiveBody}`、
`defaultExpanded`。不满足时（没有活动阶段且无内容）不渲染该组。等待态下 `hasBody=false` 时不渲染
body 容器及 margin，避免空框高度。

### D2. 流式回答归属与最终回答拆分

- live tail 中若有流式回答（ActForce 当前 `streamingMessage`/final assistant 的 answer blocks，
  或单独流式渲染路径），将它作为 `ProcessDetailsGroup` 的 children 最后一个元素渲染；同时在
  主消息循环中跳过本该在边框外渲染的同一 `AssistantAnswer`/流式回答（用
  `streamingInsideProcessGroup` 等价标记防重复）。
- 当回合完成（不再是 live tail，或最终 assistant 落盘后进入 settled 分支）时，按 ActForce 既有
  `chat-transcript-ui` 契约把最终回答拆分到折叠区下方；`hasAnswer`/`collapsesProcessDetails`
  逻辑不变。
- 流式回答内部的 Markdown/思考块/工具卡片继续复用现有组件，不复制第二套渲染；如果 ActForce
  当前流式回答与最终回答共用 `AssistantAnswer`，仅调整其挂载位置和流式状态传递，不改变其 props
  语义以外的样式。
- 流式回答在 process body 内时，peek 自动跟随/折叠锚定继续生效；完成落盘时 process 组与回答
  位置切换不应重挂载折叠状态（使用与 settled 组相同的 key，见 D4）。

### D3. 阶段文案与 LiveElapsed

- `phaseLabel(phase, t, isCompacting, queuedCount)` 继续使用现有 backend 语义；在 `Thread` 调用时
  传入 `isCompacting` 与 `queuedCount`（steering + followUp 长度），与 pi-star 一致；缺失 phase 时
  按 `streamingReply ? chat.responding : chat.waitingModel` 回退，而不是旧的
  `chat.processing.running`。
- 新增独立 `LiveElapsed({ since })` 组件：
  - 以 `Date.now()` 初始化并每 1000ms 更新；
  - `elapsed < 1000` 返回 null；
  - 使用现有 `formatTurnDuration` 格式化，等宽数字、次要色；
  - 仅挂载在 live 组且 `liveSince` 为有限数字时渲染；卸载清理 interval。
- `en.js` 增加 `chat.responding = 'Responding...'`，`zh.js` 增加 `'正在响应...'`；保留
  `chat.waitingModel` 与 `chat.processing` 既有文案，避免破坏现有 key。
- `ProcessDetailsGroup` 的 `aria-label` 把 live 阶段、elapsed/统计 parts、cache miss 信息合并，
  与 pi-star 一样可读。

### D4. Peek 门槛按消息数、标题 parts 与稳定性

- `PROCESS_PEEK_MIN_MESSAGES = 4`；`showPeek = resolvedMessageCount >= PROCESS_PEEK_MIN_MESSAGES`；
  移除按 `stepCount` 判断（保留 `stepCount` prop 兼容如无其他用途可由调用方删减或继续传但不参与
  门槛）。短回合已存储的 peek 仍按 `displayFold = fold === 'peek' && !showPeek ? 'expanded' : fold`。
- 标题 parts 仅在 `messageCount > 0` 时包含消息数（与 pi-star 新版一致），`toolCallCount > 0` 才
  包含工具数；等待态消息数为 0 时只显示 live 阶段与 elapsed，不显示 "0 messages"。
- 折叠/挂载 key：live 组使用与 settled 组一致的 `processGroupKey`（持久化 entry id / group key，
  按 anchor 区分），live turn 落盘获得 canonical entry id 或历史前置时继续沿用同一 key，保证
  ProcessFold 的折叠状态、bodyRef/peek 状态不重置；`migrateProcessFold` 继续作为临时 key 到
  canonical key 的兜底。
- 折叠锚定：活动回合在读者跟随尾部时保持贴底（`live && isScrollAtTail`）；完成后使用现有
  header/点击控件锚点逻辑，不新增滚动跳动。

### D5. 兼容、测试与文档

- 保持 `ProcessFold` 对外 props 向后兼容（新增 `liveSince?`、`hasBody?`，`stepCount` 可选）；现有
  `ProcessFold` 调用点（Thread 等）统一更新。
- Node 测试：优先将纯逻辑抽成 helper（如 `liveProcessState({ active, phase, isCompacting, queued,
  streamingReply, messageCount, itemCount })` 返回 `{ liveStep, showPeek, hasBody, parts }`）并在
  `web/src/lib/agent/` 补单元测试；同时补源码/渲染级回归测试（若仓库无 React 测试 harness，可用
  现有纯逻辑/源码断言模式验证 `showPeek` 门槛、`chat.responding` key 与 `liveSince`/`hasBody` 接入
  及 `ProcessFold` 无空 body 渲染）。
- 更新 `docs/agents/chat` 类说明（若 ActForce docs 中不存在对应文件则更新相关内部文档/注释），并
  在 `CHANGELOG.md` 的 `Unreleased` 先英文后中文记录。
- 手工烟测：新会话发送后等待阶段立即出现边框 + 阶段 + ticking elapsed；首 token/步骤到达仍在同一
  边框内；peek/折叠/展开与完成后最终回答位置正确；3 条消息以内回合无 peek 控件且已存 peek 显示
  展开；刷新页面/历史前置后折叠状态与锚点保持；浅色/深色主题与窄屏无溢出。

## Risks / Trade-offs

- **流式回答挂载位置变化**：若 live 与 settled 分支使用不同 key，可能在回答完成瞬间重挂载并丢失
  滚动位置/动画；用与 settled 组相同的 `processGroupKey` 并测试完成过渡。
- **等待态空 body 处理**：`hasBody=false` 时 body 未渲染，peek bodyRef 为空；需保证后续 steps 到达
  时 bodyRef 能正常挂载并触发 peek 贴底逻辑。
- **每秒 elapsed 重渲染**：把计时封装到独立 `LiveElapsed` 子树，避免每秒重渲染整个 ProcessFold/
  transcript；组件卸载/回合适时清理 interval。
- **按消息数改变 peek 门槛**：部分旧回合原本按 stepCount 显示/隐藏 peek 的预期会改变；这是对齐
  pi-star 当前行为的有意变更，测试锁定 `messageCount >= 4`。
- **缺少既有组件测试 harness**：ActForce web 测试以 Node 纯逻辑为主；通过抽离纯 helper + 必要的
  源码/SSR 级别断言或新增轻量测试依赖避免引入大框架，测试覆盖关键不变量即可。
