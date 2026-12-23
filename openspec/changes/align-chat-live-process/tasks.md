# Tasks

> 状态：已创建 OpenSpec change，尚未实施。所有任务默认未勾选。

## 1. 纯逻辑与文案

- [x] 1.1 在 `web/src/lib/agent/` 抽离/新增 live process 状态 helper（如 `process-live-state.js`）：
      根据 `active`、`agentPhase`、`isCompacting`、`queuedCount`、`streamingReply`、`messageCount`、
      `itemCount`、`startedAt/anchorTimestamp` 计算 `liveStep`、`liveSince`、`hasBody`、`showPeek`、
      `parts`；单测覆盖等待/响应/工具/压缩/排队/流式、elapsed<1s、`messageCount` 3 vs 4、空内容
- [x] 1.2 在 `web/src/locales/en.js` 与 `zh.js` 增加 `chat.responding`（Responding... / 正在响应...），
      确认 `chat.waitingModel`、`chat.compactingQueued`、`chat.processing` 既有 key 仍可用；补
      locale key 完整性测试
- [x] 1.3 若仓库文档有聊天说明（如 `docs/` 下），补充 live 处理过程组的等待态/计时/peek 消息数契约；
      不存在的文档不强行新建无关页面

## 2. ProcessFold 组件对齐

- [x] 2.1 `web/src/components/chat/ProcessFold.jsx`：`PROCESS_PEEK_MIN_STEPS` 改为按消息数门槛
      `PROCESS_PEEK_MIN_MESSAGES = 4`，`showPeek` 使用 `resolvedMessageCount >= 4`；短回合已存
      peek 按 expanded 渲染；更新相关注释
- [x] 2.2 新增独立 `LiveElapsed` 组件（`since` 数字、每秒 setInterval、elapsed<1s 返回 null、卸载
      清理、使用 `formatTurnDuration`、tabluar-nums/次要色），仅在 `live && liveSince` 时渲染在
      标题栏；不要把计时 state 放在整个 ProcessFold 根上
- [x] 2.3 ProcessDetailsGroup 增加可选 `liveSince`、`hasBody`（默认 true）与可选 `stepCount` 兼容；
      等待态 `hasBody=false` 时 MUST NOT 渲染 body 容器与 margin；标题 `parts` 仅在 messageCount>0
      时加入消息数、工具数>0 才加入工具数；`aria-label` 纳入 live 阶段/elapsed/统计
- [x] 2.4 保持折叠/peek/锚点/迁移逻辑不变，验证 live body 从无到有挂载时 bodyRef 正常触发 peek 贴底；
      更新必要的组件 props 类型/注释（若项目使用 JSDoc）

## 3. Thread live 回合渲染对齐

- [x] 3.1 `web/src/components/Thread.jsx` 计算 live 阶段与时间：传入
      `phaseLabel(agentPhase, t, isCompacting, queuedCount)`（queued=steering+followUp 长度），在
      `agentRunning || isCompacting || isStreaming` 时缺失 phase 回退
      `streamingReply ? 'chat.responding' : 'chat.waitingModel'`；`liveSince` 取 anchor 用户消息
      timestamp 回退 `thread.startedAt`（缺失时当前时刻）
- [x] 3.2 发送后尚无 assistant entry/steps/token 时仍渲染 ProcessDetailsGroup（`livePhase ||
      hasLiveBody`），传 `hasBody`；确保空等待态不渲染空 body、不改变 composer 布局
- [x] 3.3 流式回答归属：活动期间把流式回答（ActForce 现有 `streamingMessage`/final streaming
      answer 等价物）作为 live ProcessDetailsGroup body 的最后一个元素渲染，并阻止其在边框外重复
      渲染（`streamingInsideProcessGroup` 等价标记）；完成后按现有最终回答拆分逻辑渲染到折叠区下方
      一次，复用现有 AssistantAnswer/Markdown/思考/工具组件不复制渲染
- [x] 3.4 稳定 processGroupKey：live 组与 settled 组使用同一 canonical key（anchor/entry/group key），
      回合落盘获得正式 id 或历史前置时不重挂载、不丢折叠状态；保留现有 live key 迁移兜底
- [x] 3.5 滚动/折叠锚定：活动回合跟随尾部时折叠保持贴底，完成后使用现有 header/点击控件锚点；
      验证 peek 贴底在 body 从无到有和流式文本增长时仍工作
- [x] 3.6 保持现有 `showProcess`/最终回答/附件/artifact/错误/通知/历史分页逻辑不回归；清理不再使用的
      旧等待态裸行渲染/旧 `chat.processing.running` 回退调用（若仅此处使用）

## 4. 测试与验证

- [x] 4.1 新增/更新纯逻辑 Node 测试：`liveStep` 回退顺序、elapsed 显示条件、`hasBody`、peek
      `messageCount` 门槛、parts 空计数省略、稳定 key/折叠状态迁移；沿用 `web/package.json` 的
      `npm test` 脚本
- [x] 4.2 若条件允许补组件/SSR/源码级回归断言（不引入重型测试框架），覆盖：
      等待态带边框且无空 body、`chat.responding` key 存在、peek 门槛不再引用 stepCount、流式回答
      在 live 组内且不重复；至少用现有纯测试模式锁定关键源码不变量
- [x] 4.3 运行 `cd web && pnpm test` 与 `cd web && pnpm build`（Chrome 84 基线）确认通过
- [ ] 4.4 手工烟测：新会话发送后等待阶段立即出现边框 + 阶段 + ticking elapsed；首个 token/工具步骤
      在同一边框内；折叠/peek 不丢流式回答；3 条消息内无 peek 控件且已存 peek 展开；刷新/加载更早
      历史后折叠状态与滚动锚点保持；浅色/深色/窄屏检查
- [x] 4.5 在 `CHANGELOG.md` 的 `Unreleased` 先写英文再写中文条目（用户视角：等待即显示处理过程框、
      实时阶段与耗时、折叠/peek 跟随流式回答、短回合隐藏 peek 控件）
- [ ] 4.6 运行 `openspec validate align-chat-live-process --strict`，实现验收后按流程归档并更新主
      `chat-transcript-ui` spec

## 5. 明确不做（记录，不作为任务）

- 不移植 pi-star 的 family usage 事件化/取消轮询改造（ActForce 当前没有对应家族用量 UI）。
- 不改变已完成回合的最终回答拆分布局与 `chat-transcript-ui` 既有折叠/历史分页契约。
- 不重做 ActForce 的 ProcessFold 视觉 token、不引入 pi-star `settings.css`/CSS 变量。
