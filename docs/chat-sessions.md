# AI 会话与运行时（v3 JSONL）

AI 对话以 pi v3 JSONL 会话文件为唯一事实来源，不再使用 SQLite `conversations` /
`messages` 表。

## 目录布局

```text
<ACTFORCE_DATA_ROOT>/agent/sessions/<encoded-cwd>/<timestamp>_<sessionId>.jsonl
<ACTFORCE_DATA_ROOT>/agent/skills/                 SKILL.md 目录
<ACTFORCE_DATA_ROOT>/agent/AGENTS.md               全局指令
<ACTFORCE_DATA_ROOT>/files/chat/<sessionId>/       用户上传附件
<ACTFORCE_DATA_ROOT>/cache/session-index.json      会话列表缓存（可删）
<project-root>/.fodelta/                           每 cwd 共享的 checkpoint 仓库（marker: actforce.json）
```

- 会话 id 为 UUID v7，即 header `id`，也是 API 的 `{id}`。会话归属不由数据库保存：
  会话项目根据 header `cwd` 与单用户 `projects.root_dir` 解析；找不到时按 `cwd` 兜底。
- 会话头部：`{"type":"session","version":3,"id","timestamp","cwd","parentSession"?}`。
  Entry 使用标准 v3 形状（message / model_change / thinking_level_change / compaction /
  branch_summary / custom / raw），消息是结构化 `AgentMessage`（text/image/thinking/
  toolCall/toolResult/custom）。
- ActForce custom entries（`customType` + `data.version`）：
  - `actforce:backend` — `{"version":1,"backend":"quickpi"|"agentcore"}`
  - `actforce:tool-selection` — `{"version":1,"preset":?,"tools":[...]}`
  - `actforce:checkpoints` — 每轮 checkpoint 记录（`format/kind/turn/oid/parent/afterEntryId/files`）
  - `actforce:process` — agent-core 步骤过程消息（`custom_message`）
  - `actforce:subagent-status` / `actforce:subagent-result` / `actforce:subagent-meta`
  - `actforce:subagent-notification` — 子代理终态可见通知（`custom_message`，进入 transcript）
  - `actforce:subagent-event` / `actforce:subagent-event-ack` — 子代理终态 inbox 事件与确认
    （普通 `custom`，隐藏控制面，不进入模型上下文或聊天 transcript）
- 改名写 `session_info` entry；标题可由首条消息自动生成。模型、思考等级、工具选择也写 entry，
  重开会话时恢复；运行中不允许切换模型/思考等级/工具/引擎。
- 会话文件支持多分支：切换当前 leaf 追加只追加的 `{"type":"leaf_pointer","leafId":...}` 控制行
  （不是 entry，`session_info` 仍写标准 entry）；重开/快照按该指针与后续 entry 解析当前分支。
  Fork 生成新 v3 文件，header `parentSession` 指向源文件；branch 模式复制 root→entry 路径，
  tree 模式复制全部 entries，标题默认追加 ` (fork)`。

## 引擎

- **QuickPI**（默认）：进程内 `quickpi-harness` 直接绑定持久化 `V3SessionRepo`，支持
  prompt/steer/followUp/abort/compact/重试/自动压缩/断线恢复/中断工具修复；不再有
  `InMemorySessionRepo` 与从 SQLite 回灌历史。
- **AgentCore**（兼容，legacy）：通过适配层把技能/步骤引擎接入同一 v3 会话与结构化事件；步骤过程在
  历史中保存为 `actforce:process`，前端归入简化「处理过程」折叠区。仅支持 prompt/abort/setModel/
  setThinkingLevel/setTools/setSessionName/getState/navigateTree/forkBranch/clone；compact/
  abortCompaction/setAutoCompaction/clearQueue/steer/followUp/getTools 等不支持的命令会明确返回
  `400 {"code":"unsupported_command"}`，不再返回假成功。`POST /api/agent/{id}/command
  {type:"setBackend",backend:"quickpi"|"agentcore"}` 仅在空闲且非压缩中时生效：写入
  `actforce:backend` entry 并重建运行时，保留会话模型/思考级别/工具等设置；运行中返回
  `409 session_busy` 且不写入。

## 子代理协作

- 批量查询/等待：`get_subagent_results(agent_ids?: string[], wait?: "none"|"any"|"all",
  wait_timeout?: 秒)` 一次返回或等待当前父会话下的多个子代理（省略/空 `agent_ids` 表示全部
  子代理，未知或非本会话 id 报错）；原有单查 `get_subagent_result`、`stop_subagent`、`resume`
  的契约保持不变。等待基于状态通知而非固定间隔轮询，超时返回 `timed_out: true` 与当前快照。
- 后台唤醒：`Agent`/`resume` 的 `run_in_background=true` 默认 `wake_parent=true`，子代理终态除
  写入子会话状态/结果与父会话可见 `actforce:subagent-notification` 外，还会向父会话追加隐藏
  `actforce:subagent-event`；前景调用不产生事件，`wake_parent=false` 可 opt-out。父会话可
  暂停/恢复自动唤醒（显式 abort/停止时暂停），恢复或重新打开会话时续投 pending 事件。
- 投递语义：短窗口内的多个终态事件合并成一个 `[actforce:subagent-events]` 信封，异步以
  `followUp` 投递给运行中或空闲的父会话（不默认 steer 打断）；信封持久化进入 transcript 后
  才写 `actforce:subagent-event-ack`。未落盘或被停止/清队列丢弃时事件保持 pending，之后以
  同一 `event_id` 重投（至少一次）；每个父会话 pending 队列有界（256），溢出丢弃最旧事件并
  写 `outcome=overflow` 的 ack 与 warning。事件只保存有界摘要/错误，完整结果通过批量查询或
  子会话读取。
- AutonomyAgent 的执行会话复用上述批量查询与终态唤醒能力，详见
  [autonomy-agent.md](autonomy-agent.md)。

## HTTP API（单用户，无 identity/JWT）

```text
GET    /api/sessions?details=1
GET    /api/sessions/{id}?tail=&before=&tree=&deferThinking=&deferMedia=
PATCH  /api/sessions/{id}                 {name}
DELETE /api/sessions/{id}                 级联删除子会话文件与附件目录，不删项目目录/.fodelta
GET    /api/sessions/{id}/entries?after=&limit=&previewChars=
GET    /api/sessions/{id}/context?leafId=&tail=&before=&deferThinking=&deferMedia=
POST   /api/sessions/{id}/fork            {mode?:"branch"|"tree",entryId?,title?,cwd?}
POST   /api/sessions/{id}/leaf            {leafId}（运行中返回 409 session_busy）
GET    /api/sessions/{id}/artifacts?leafId=
GET    /api/sessions/{id}/checkpoints     只读列表，不提供 diff/blob
POST   /api/sessions/{id}/files           multipart 上传，存 <files/chat>/<sessionId>/
GET    /api/sessions/{id}/files/{filename}
GET    /api/fs/file?path=<abs>&download=0|1   仅 allowed roots 内文件
POST   /api/agent/new                     {cwd?,llm_model_id?,backend?,name?,thinking_level?,tool_names?,message?}
POST   /api/agent/{id}/command            {type: prompt|steer|followUp|abort|compact|abortCompaction|
                                            setModel|setThinkingLevel|setTools|setAutoCompaction|
                                            setSessionName|setBackend|getState|getTools|clearQueue|
                                            navigateTree|forkBranch|clone}
GET    /api/agent/backends                {default:"quickpi",backends:[{id,label,available}]}
GET    /api/agent/running
GET    /stream                            WebSocket 通道总线
```

- `/api/projects`、`/api/fs/browse`、`/api/fs/file`、`/api/llm/catalog`（只读模型目录）同样为
  单用户本地接口，不需要 `X-Identity-Id` / JWT；频道、客服、连接器、管理接口保持原身份体系。
- 错误响应统一 `{"code","message","details"?}`；主要错误码：`session_not_found`、
  `invalid_argument`、`invalid_thinking_level`、`session_busy`、`invalid_cwd`、
  `project_not_found`、`project_conflict`、`path_outside_allowed_roots`、`file_not_found`、
  `payload_too_large`、`runtime_unavailable`。

## 结构化事件与流总线

`GET /stream` 帧：`{"op":"ready"}`、`{"op":"sub","id":1,"channel":"agent:<id>","cursor":17}`、
`sub_ok` / `sub_err`、`ev {channel,seq,data}`、`gap`、`cmd` / `cmd_result`。channel 为
`agent:<sessionId>`、`sessions:status` 与模型 OAuth 流程的 `auth:<flowId>`（仅 flow 发起管理员可订阅，
详见 [docs/online-llm-models.md](online-llm-models.md)）；每个 channel 独立 `seq`，内存环形缓冲（agent 8 MiB /
2048 条），游标过期返回 `gap`，客户端重新 `GET /api/sessions/{id}` 拉快照；服务重启后 seq 归零，
客户端重连一律先快照。心跳使用 WebSocket 控制帧 Ping/Pong（25s；文本 `ping`/`pong` 仍兼容）。
`cmd` 可在 WebSocket 上执行 agent 命令并返回 `cmd_result {channel,id,status,body}`，命令执行在独立
任务中不阻塞事件读取；HTTP `POST /api/agent/{id}/command` 始终保留为无连接时的回退。

`ev.data.type`：`agent_start`、`message_start`、`message_update`（`assistantMessageEvent`：
`text_start/delta/end`、`thinking_start/delta/end`、`toolcall_start/delta/end`、`done/error`）、
`message_end`、`tool_execution_start/update/end`、`agent_end`、`agent_settled`、`prompt_done`、
`prompt_error`、`retry_scheduled`、`compaction_start/end`、`queue_update`、`turn_checkpoint`、
`error`，以及 agent-core 的 `process_update/process_end`。`agent_end` 表示本次 agent loop 结束
（不负责整轮结算）；命令任务收尾按 `prompt_error`（有错误时）→ `agent_settled`（含 `aborted`）→
`prompt_done`（含 `aborted`）→ `turn_checkpoint` 发出。
服务端按 Pi Star 规则裁剪：丢弃 `turn_start/turn_end/entry_appended` 与 system 消息，
嵌套 codemode 调用瘦身、`details.calls` 上限 200、`tool_execution_end` 不带 result，
超大字段/事件截断到 64 KiB / 512 KiB。

- 前端通过 SharedWorker 共享每个浏览器 profile 的一条 `/stream` 连接（不可用时回退 Web Locks
  选主 + BroadcastChannel，再退回直连）；relay 按 channel 合并服务端订阅、映射本地/服务端订阅 id、
  为每个标签回写 `sub_ok`/`sub_err`，并支持事件环形回放与按标签映射 `cmd` requestId。
  每个 channel 维护 `cursor/lastSeq` 并丢弃重复或倒退的 `seq`；收到 `gap` 先触发 `onGap`
  重拉快照，再从 live 重订；`waitForSubscription(channel)` 等待 `sub_ok`。
- `connectionSnapshot()` 提供只读诊断快照（最近 50 条事件/gap、脱敏裁剪、channel/shared 状态），
  供 Debug 面板展示；前端逻辑测试通过 `cd web && pnpm test` 运行（Node 20/22/24）。

## Checkpoint 与 Artifact

- fodelta 发现顺序：`FODELTA_BIN` → 可执行同目录 `bin/`、`pi-runtime/bin/`、`resources/bin/`
  → 调试候选 → `PATH`。仅允许 `init/commit/diff/log/show/status`，禁止 `restore/rollback`，
  不回写工作区文件；`.fodelta` 必须带 `actforce.json` marker，外来源/祖先仓库拒绝操作。
- 首次 prompt 前建立 baseline；每次 run 结算（含 abort）后 `commit_turn` 记录当轮改动文件到
  `actforce:checkpoints`，成功后推送 `turn_checkpoint` 事件；启动/读取时 reconcile 补写
  commit 成功但 entry 未落的记录。缺失 fodelta 时 checkpoint 关闭，会话与工具来源 artifact 仍可用。
- Artifact 聚合：`GET /api/sessions/{id}/artifacts?leafId=` 合并成功 `write/edit/apply_patch`
  工具写入、checkpoint 每轮文件、附件/引擎产出。规则：失败工具调用忽略；删除不新增行；
  先前记录但磁盘不存在的文件保留并 `missing:true`；rename 保留 `originalPath`；`sources`
  为 `tool/checkpoint/engine` 并集；按会话文件 revision 缓存并轻量刷新 missing。
  前端回答下方显示当轮文件 chips，右侧面板列出会话 artifact 并复用现有 `FilePreviewPane`
  预览；checkpoint 可用时支持 TurnChanges 与 unified/split DiffView。

## 前端展示

- 保留 ActForce 现有布局/主题/组件风格；用户消息与附件沿用现有渲染；助手最终回答保留 Markdown。
- 助手思考块以可折叠卡片展示，首个非空行作为预览，完整内容按需延迟加载，并显示逐块耗时。
- 活动回合发送后、尚无 assistant 步骤或流式 token 的等待阶段即渲染带边框的 live 处理过程组，
  标题显示 spinner、实时阶段（`chat.waitingModel` / `chat.responding`，以及工具、压缩
  `chat.compactingQueued`、排队消息等阶段）和从 anchor 用户消息时间戳（缺失时回退会话
  `startedAt`）起每秒走动的耗时；不足 1 秒不显示计时，等待态无正文时不渲染空 body/margin。
- 思考、文本、工具调用、bash、agent-core `actforce:process`、compaction 与图片过程块归入
  「处理过程」折叠区，最终回答（末尾文本/图片）拆分在折叠区之外；live 期间流式回答放在 live
  折叠区 body 的最后并随折叠/peek 一起收敛，回合完成后仍拆分到折叠区外一次，不重复渲染。
- 折叠区支持 `collapsed`/`expanded`/`peek` 三态并持久化到 localStorage（按会话 + turn 作用域），
  live 与 settled 组使用同一 canonical key 并在落盘获得正式 entry id / 历史前置时不重挂载，保留
  折叠状态与滚动锚点；live turn 默认展开，跟随尾部时保持贴底。已存 live key 到 canonical entry id
  的迁移继续作为兜底。
- peek 控件门槛按消息数而非步骤数：`messageCount >= 4` 才显示上下「只看最近几步」控件；3 条消息
  及以内隐藏控件，已存 peek 状态按展开态渲染。标题仅在 `messageCount > 0` / 工具数 > 0 时显示
  对应统计，live 标题的 `aria-label` 合并阶段、耗时与统计信息。
- 助手消息头显示解析后的模型展示名；流式时显示估算 token 数与 0.5 秒后的 t/s，完成后显示
  usage（输入/输出/缓存读/缓存写）与未被折叠区重复展示的 turn/消息耗时。
- 历史按 `tail/before` 分页；新建会话点击只进草稿态，首次发送才创建会话文件；断线重连以
  `/api/sessions/{id}` 快照为准，按 seq 应用增量。
