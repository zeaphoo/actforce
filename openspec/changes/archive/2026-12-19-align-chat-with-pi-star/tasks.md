# Tasks

> 拆分原则：每个任务只交付一个可独立验证的行为、接口或模块；优先控制在 0.5–1.5 人日；
> 每个任务必须写明涉及范围与验证方式；跨模块集成通过阶段 Gate 验证。任何阶段结束时主分支
> 必须能构建，Phase 1 先打通一条端到端垂直切片，再横向补全能力。

## 0. 前置对齐与契约冻结

- [x] 0.1 冻结模块布局与依赖方向：确定会话存储、运行时/引擎适配、checkpoint/artifact、
      流总线、API 路由与前端数据层的文件/模块归属（参考 `design.md` 的 Implementation Layout）；
      验证：设计文档列出模块、文件路径、依赖方向且评审通过
- [x] 0.2 冻结 HTTP API 契约：逐接口列出 method/path、请求/响应 JSON、状态码与错误码
      （sessions 列表/详情/entries/context/artifacts/checkpoints、agent new/command/running、
      projects、upload/files、stream）；写入 `docs/` 或本 change 附录；验证：评审通过且无
      “待定”字段
- [x] 0.3 冻结 wire 事件契约：输出每种事件的 JSON 示例、字段语义、序号/通道帧格式、订阅/游标/
      gap/快照语义，覆盖 message/think/toolcall/tool_execution/process/retry/compaction/
      turn_checkpoint/error；验证：与前端类型示例对齐并评审通过
- [x] 0.4 冻结 custom entry 契约：`actforce:backend`、`actforce:tool-selection`、
      `actforce:checkpoints`、`actforce:process`、`actforce:subagent-status`、
      `actforce:subagent-result` 的 JSON schema、读写归属、读取投影规则；验证：评审通过
- [x] 0.5 引擎能力差异审计：比对 `crates/quickpi-*` 与 Pi Star `crates/pi-star-*` 对应 crate
      （确认除重命名外的实际差异、缺失或需移植模块），列出 codemode/MCP/subagent/fodelta/
      provider/工具等移植来源与方式；验证：产出差异与移植清单，逐项标注“移植/适配/不搬”
- [x] 0.6 现有代码影响盘点：盘点 `app.rs`/`auth.rs` 中间件、`chat.rs`、`database.rs`、`models.rs`、
      `projects.rs`、`fs_browse.rs`、上传/文件服务、频道 WS 总线、前端 `api.js`/`aiThreads.js`/
      `threadStore.js`/`Thread.jsx`/`ChatPage.jsx`/`Project*`/`ArtifactPane.jsx` 的引用与删除影响；
      验证：清单覆盖每处待改/待删文件与对应任务编号
- [x] 0.7 构建与依赖策略：确认 fodelta 二进制的获取/随包/发现方式、quickpi crate 版本是否原样
      使用、Pi Star 代码移植的许可证/NOTICE 记录、CI 中 faux/mock provider 与 fodelta 不可用
      时的测试策略；验证：评审通过且记录在文档
- [x] 0.8 风险与分期评审：确认 Phase 1 垂直切片范围、不做项、各阶段 Gate 标准；验证：评审结论
      记录到 `design.md`/`proposal.md`

## 1. 阶段 Gate：端到端垂直切片（Walking Skeleton）

- [x] 1.1 实现最小 v3 JSONL 会话存储：header 生成与解析、user/assistant 文本 message entry 追加、
      按 session id 查找/重开；暂不接分支/全部 entry 类型；验证：单测覆盖创建/追加/重开/损坏行
- [x] 1.2 实现最小 `SessionRepo`/`SessionStorage` 适配器并接入 `AgentHarness`：新会话可直接
      open 持久化会话，prompt 文本消息落文件；验证：单测用 `FauxProvider` 跑通一次 prompt 并
      在文件中看到 user/assistant entries
- [x] 1.3 实现最小 `HarnessBackend` prompt 流：持久化会话上发送文本，转发
      `message_start/message_update/message_end/agent_end`（仅文本增量），落盘最终 assistant
      message；验证：faux 测试断言事件顺序与文件内容
- [x] 1.4 实现最小 `/stream` 通道与 `/api/agent/new`、`POST /api/agent/{id}/command`、
      `GET /api/sessions/{id}`：`agent:<id>` 订阅实时文本事件，快照接口返回 `messages/entryIds/
      snapshotRevision`；无需 identity；验证：路由集成测试覆盖创建/订阅/发送/读取
- [x] 1.5 实现最小前端数据层切片：新 `types`/事件解析、单会话 streaming store、最小
      `session-state`、重写最小会话加载/发送绑定；页面暂用现有 Thread 文本气泡渲染流式回答；
      验证：node 逻辑测试 + 手动打开页面发送消息并刷新后仍存在
- [x] 1.6 Gate M1：执行“新建会话 → 发送文本 → 流式显示 → 刷新/重启后重新打开仍恢复消息”
      端到端脚本或测试；验证：CI 或可重复本地命令通过，主分支构建与现有测试通过

## 2. 会话存储与单用户 API 完整化

- [x] 2.1 补齐 v3 Entry 编解码：Message/ModelChange/ThinkingLevel/ActiveTools/Compaction/
      BranchSummary/Custom/Raw 全部类型及 v3 字段（含 timestamp/terminate/custom data）；验证：
      单测逐类型 round-trip
- [x] 2.2 实现 custom entry helper 与读取投影：写入/读取 `actforce:*` custom entries，读取未知
      类型忽略不破坏 transcript；验证：单测覆盖 0.4 定义的每种 custom entry
- [x] 2.3 实现 active branch/leaf 切片与 tree 构建：`slice_active_branch`、`build_tree`、leaf
      解析、分支过滤；验证：单测覆盖线性/分支/孤立 parent/compaction 边界
- [x] 2.4 实现 `build_context` 投影与分页：`tail/before`、`hasMore/oldestEntryId`、
      `deferThinking/deferMedia` 缩略与延迟标记、system 消息隐藏、custom/compaction 映射；
      验证：单测覆盖分页游标、defer 字段、未知 entry 忽略
- [x] 2.5 实现会话设置读取：从 entries 解析有效 model/thinking/tools/backend、title/name、
      session 统计；验证：单测覆盖多 entry 覆盖顺序、空值 fallback
- [x] 2.6 实现中断 tool call 检测与修复：未闭合 toolCall 对应 synthetic interrupted toolResult，
      读取/打开时修复并标状态；验证：构造未闭合文件单测覆盖修复结果与不误修已闭合调用
- [x] 2.7 实现会话索引缓存：扫描 sessions 目录、按 mtime/size/revision 缓存列表行、按 id 解析
      路径、项目解析（按 cwd 匹配 projects.root_dir）、子会话 relation；验证：单测覆盖新增/
      修改/删除/子会话识别/缓存命中与失效
- [x] 2.8 实现会话列表/详情/entries/context 路由：`GET /api/sessions?details=1`、
      `GET /api/sessions/{id}`（含 leafId/tree 可选/snapshotRevision/stats/turnCheckpoints）、
      `/{id}/entries`、`/{id}/context`；无 identity 依赖；验证：路由集成测试覆盖分页与 404
- [x] 2.9 实现会话改名与删除：PATCH 写 `session_info` entry，DELETE 处理运行中会话、
      子会话/附件/索引清理且不删除项目目录与 `.fodelta`；验证：集成测试覆盖运行中删除、
      级联策略、文件清理
- [x] 2.10 数据库新迁移：删除旧 `messages`/`conversations` 表及索引；重建单用户 `projects`
      表（去 owner 字段、全局唯一默认项目约束）；更新 `models.rs`/`database.rs`；验证：空库
      up/down/up 通过，其他业务表无变化
- [x] 2.11 项目 API 单用户化：`/api/projects` 去 identity 过滤与 owner 字段，保留默认项目
      懒创建、不可删默认、唯一 root、PATCH 校验；验证：无 identity 集成测试覆盖 CRUD/错误码
- [x] 2.12 目录浏览/文件/预览路由单用户化：`/api/fs/browse`、文件读取/预览无需 identity，
      保持路径规范化、allowed roots 与防穿越校验；验证：集成测试覆盖无 identity、路径穿越拒绝
- [x] 2.13 上传与附件路径改为按 session 组织：multipart/大小限制/临时目录移动/唯一文件名，
      返回 URL 与消息附件 block 字段兼容现有前端；验证：集成测试覆盖上传、大小超限、删除会话
      清理附件
- [x] 2.14 会话创建与项目绑定：`/api/agent/new` 接收 cwd/model/backend，按 cwd 解析或创建项目、
      写入 header.cwd；项目 root 修改只影响后续新会话；验证：集成测试覆盖默认项目、指定目录、
      修改项目后已有会话 cwd 不变
- [x] 2.15 删除旧 chat 路由与实现：移除 `/api/chat`/`/api/chat/ws`/旧 conversations 路由、
      `ChatState` 旧字段、旧 `create_message/get_messages` 在对话链路引用；验证：旧路由 404，
      全 workspace 编译与既有非 chat 测试通过
- [x] 2.16 最小标题/自动命名策略：首条消息或空标题时写入 `session_info`，保留可配置/可关闭；
      验证：集成测试覆盖标题生成与改名覆盖
- [x] 2.17 Gate M2：会话文件 CRUD/列表/索引/分页/删除/上传/项目单用户链路测试通过，旧 chat
      表与路由已移除且服务正常启动

## 3. QuickPI 持久化运行时完整化

- [x] 3.1 完善 `SessionRuntime` 注册表生命周期：懒打开/关闭、idle TTL 回收、in_flight 计数、
      running 查询、并发 open 去重、删除/关闭竞态；验证：并发单测覆盖重复 open/回收中发送/
      删除运行中会话
- [x] 3.2 完善模型与 provider 解析：按会话 effective model 与系统模型配置构建 provider，
      支持当前模型表协议（openai-completions/responses/anthropic 等现有支持面）、缺失/禁用
      model 的明确错误；验证：单测/集成测试覆盖解析、fallback、不支持协议错误
- [x] 3.3 完善执行环境与 prompt 资源：cwd=header.cwd（项目 root/default project），allowed roots
      包含项目目录、附件目录、disks，skills/AGENTS.md/context files 加载，隔离 `ACTFORCE_AGENT_DIR`
      之外路径；验证：单测覆盖 cwd/roots 边界、项目目录缺失错误、skills/AGENTS 注入
- [x] 3.4 补齐结构化事件映射：序列化 `AgentEvent`/`AssistantMessageEvent` 所有现有变体、
      message/toolCall/toolResult/usage/duration/stopReason、`retry_scheduled`、`turn_end`；
      验证：faux 脚本 golden 事件测试（文本/思考/多工具/错误/重试）
- [x] 3.5 实现 wire 裁剪与大小保护：大 tool 输出/图片/思考的字段传输策略、嵌套工具事件先保留
      原始映射、事件 payload 上限；验证：单测覆盖截断标记与关键字段不丢失
- [x] 3.6 实现命令路由器：`POST /api/agent/{id}/command` 支持 prompt/steer/followUp/abort/
      compact/abortCompaction/setModel/setThinkingLevel/setTools/setAutoCompaction，统一校验/
      错误码/session 不存在/running 状态；验证：集成测试每命令成功与错误分支
- [x] 3.7 实现 prompt 确认语义：等待 user entry 落盘后响应，支持文本/图片/附件路径注入；
      模型/运行初始化失败返回拒绝错误；验证：单测模拟落盘前失败与恢复，前端恢复语义可对接
- [x] 3.8 实现队列与 compaction 暂停：steer/follow-up 队列、手动 compaction 期间 parked prompt
      FIFO flush、压缩失败/拒绝时保留队列；验证：faux 测试覆盖多项队列/压缩中发送/结束后执行
- [x] 3.9 实现模型/思考/工具选择 command 落盘与锁定：空闲切换写 entries 并更新 runtime；运行中
      拒绝并返回 busy；重开读取最后值；验证：单测覆盖切换/锁定/重开
- [x] 3.10 实现 compaction/retry/abort 生命周期事件与状态：compaction_start/end、自动压缩阈值
      配置、重试调度事件、abort 后 done/agent_end 语义；验证：faux 测试覆盖手动/自动压缩、
      重试成功、abort 结果
- [x] 3.11 实现重启恢复：进程重启后无 live runtime 的会话可打开/继续；未完成运行标记
      interrupted、修复未闭合 tool call、恢复 stale subagent 状态；验证：重启集成测试覆盖文本
      与工具未闭合场景
- [x] 3.12 删除旧 `quickpi_runtime.rs`/`InMemorySessionRepo`/`hydrate` 路径，切换 chat 到新
      `SessionRuntime`；保证 `quickpi::runtime` 如不再使用可删除或仅保留测试辅助；验证：
      旧模块无引用，workspace 编译/测试通过
- [x] 3.13 Gate M3：真实 provider 或 faux 完成“带工具调用（write+read）→ 结构化落盘 →
      重启恢复 → 继续对话”测试，全部命令面集成测试通过

## 4. 流总线、订阅与重连

- [x] 4.1 实现服务端 stream hub 骨架：连接注册、channel 订阅表、环形缓冲、每事件 seq、游标
      恢复、gap 标记、慢消费者丢弃/关闭、心跳与 pong、连接数限制；验证：协议单测覆盖基本帧、
      seq 去重、环形溢出 gap、慢消费者
- [x] 4.2 实现 `agent:<sessionId>` source：订阅时返回运行状态/必要快照元数据，将 runtime wire
      事件与 `turn_checkpoint` 广播到通道，无 live runtime 时正确空跑/释放；验证：faux 运行中
      多订阅者、新订阅者、运行结束释放
- [x] 4.3 实现 `sessions:status` source：会话列表 revision/running 集合变化推送（可按 Pi Star
      snapshot/delta 方式裁剪），驱动侧边栏更新；验证：新建/删除/运行开始结束触发推送
- [x] 4.4 实现 WS 路由与协议：`/stream` 升级、订阅/退订/游标恢复/错误帧/大小限制，无 identity
      参数；验证：集成测试覆盖协议帧、非法 channel、超限、断开清理
- [x] 4.5 前端总线扩展：在现有 `web/src/lib/stream/` 增加 agent/session channel 订阅、事件
      序号跟踪、gap/断线回调快照重拉、SharedWorker/leader/direct 三种路径均可用；验证：现有
      流测试扩展覆盖订阅合并、seq 去重、gap 后重订阅
- [x] 4.6 客户端快照与流排序整合：连接期间先取快照再应用后续事件，按 revision/seq 丢弃过期
      快照，运行结束/重连避免重复消息；验证：模拟 WS 延迟/乱序/断线/服务重启的集成测试
- [x] 4.7 接入前端会话列表与运行时：会话状态变化通过 `sessions:status` 更新，不再轮询；
      运行中/队列/压缩状态来自事件与快照；验证：集成测试或烟测覆盖两个页面/重连场景
- [x] 4.8 Gate M4：断线重连不重复不丢消息、慢消费者触发 gap 后恢复、服务重启后打开会话正确
      显示 interrupted/恢复状态

## 5. 前端数据层、历史与会话交互

- [x] 5.1 建立前端 agent 模块与类型文件：wire/AgentMessage/Entry/Snapshot/Artifact/命令类型
      与后端契约一致；验证：类型检查/单测示例与 0.2/0.3 契约一致
- [x] 5.2 移植/实现 `agent-event-wire` 投影：事件过滤、去签名、大字段裁剪、思考/图片延迟标记
      保留、未知事件忽略；验证：node 单测覆盖每类输入/输出
- [x] 5.3 实现 streaming-message store/reducer：文本/思考/toolcall start/delta/end、done/error、
      reset/snapshot；验证：node 单测覆盖首包重置、toolcall 参数增量、结束替换
- [x] 5.4 实现 session-state reducer：messages/entryIds、toolResult 去重/替换、early tool results、
      用户消息乐观交付/拒绝移除、run settle/idle、compaction/phase 状态；验证：node 单测覆盖
      重复 toolResult、重放、settle 清理、reset
- [x] 5.5 实现 message-keys 与 message-display 辅助：entry id/live key/alias 映射，简化过程
      分组（最终回答 vs process 条目）与 tool result/状态派生；验证：node 单测覆盖 alias 保持
      与分组边界
- [x] 5.6 重写 API 客户端与 `aiThreads`/`threadStore` 核心：会话列表、快照、分页、命令发送、
      乐观用户消息、失败恢复、命令 busy 错误显示；移除旧 1s flush/`done` reload/旧 WS；验证：
      单测 + 手动创建/发送/刷新
- [x] 5.7 附件上传与发送绑定新模型：上传后构造消息附件 block、预览 URL、失败恢复；验证：
      逻辑/集成测试覆盖文本+附件发送与上传失败
- [x] 5.8 历史分页与滚动锚定：`before` 加载更早消息、`hasMore` 终止、替换已加载 transcript 时
      保持可见消息位置；验证：逻辑测试 + 长会话手动测试无跳动/不重复请求
- [x] 5.9 新建会话草稿态：点击新建不创建后端会话，首次发送才 `POST /api/agent/new`，未发送
      离开无残留会话；验证：交互测试/烟测覆盖新建→离开、新建→发送→导航到会话
- [x] 5.10 项目与模型/思考/工具选择前端绑定：项目列表/创建/选择/目录选择器改单用户 API；
      会话模型选择走命令并更新本地状态；保留现有模型/项目选择器外观；验证：烟测覆盖新建
      项目→新建会话→切换模型/项目
- [x] 5.11 会话列表动作：重命名、删除（运行中确认）、创建/删除/重命名与 `sessions:status`
      同步；验证：烟测 + 列表状态测试
- [x] 5.12 Gate M5：前端完全移除旧 `/api/chat`/旧 WS 依赖，列表/打开/发送/刷新/重连/删除/
      分页/项目模型选择全部走新数据层并通过构建与逻辑测试

## 6. 前端展示（保留现有视觉，简化过程与思考）

- [x] 6.1 结构化消息渲染改造：用户文本+附件沿用现有 `MessageAttachments`；assistant 文本/
      图片 block 沿用现有 Markdown/图片预览；过滤系统/内部消息；验证：单测/烟测覆盖多种
      content block
- [x] 6.2 实现简化「处理过程」组件：流式中紧凑状态行（工具数/当前步骤/耗时/思考中），结束后
      默认折叠摘要，点击展开显示简略步骤列表（工具名+参数/结果摘要+状态）与思考预览，支持
      无工具仅思考/无过程直接回答；验证：组件逻辑测试 + 手动流式观察
- [x] 6.3 处理过程数据分组：从 assistant content blocks（toolCall/thinking）与 toolResult entries、
      `actforce:process` 条目生成统一过程条目，按 `toolCallId` 配对并标注 running/success/error/
      interrupted；验证：node 单测覆盖配对、失败工具、无结果中断
- [x] 6.4 错误/状态提示简化：interrupted、provider error、截断（length）、compaction 提示用
      简短行/标签展示，不实现 notice 体系；验证：场景烟测
- [x] 6.5 输入区与运行状态：发送中/运行中/队列状态（若保留）/parked/abort 按钮与错误提示
      接入新命令与状态；附件的发送/预览/移除保持现有交互；验证：发送/中止/压缩/队列烟测
- [x] 6.6 清理旧展示分支：移除 Thread/StepStatus 中依赖旧 `step_status`/旧 WS 的代码或改为
      兼容展示，删除不再使用的旧组件引用；验证：全局搜索无旧事件字段消费，构建通过
- [x] 6.7 更新中英文 i18n（处理过程、步骤摘要、artifact 列表/空态/missing/renamed、运行状态、
      错误提示）并保持现有主题 token；验证：切换语言无缺失 key，桌面/移动布局不破裂
- [x] 6.8 Gate M6：工具调用/思考/错误/中断/压缩在简化组件下正确展示，回答 Markdown/附件/
      图片/项目模型选择外观回归通过

## 7. Artifact 与 fodelta checkpoint

- [x] 7.1 实现 artifact 类型与纯聚合函数：从 branch entries 提取成功 write/edit/apply_patch
      工具写入（解析 toolCall input 与成功 toolResult、忽略失败）、checkpoint files、engine/
      attachment 输出；实现路径规范化、合并规则（writes 最大、时间最大、sources 并集、
      rename/status 覆盖、first-seen 排序）；验证：单测覆盖多来源/重命名/失败调用/删除路径
- [x] 7.2 实现 fodelta 适配器：发现与版本探测（`FODELTA_BIN`/随包路径）、命令白名单
      `init/commit/diff/log/show/status`、超时/输出字节上限、参数安全、解析 name-status/commit/
      log；验证：单测 + 可用二进制时的集成测试（缺失时显式标注/跳过策略）
- [x] 7.3 实现 CheckpointStore：打开/初始化 `.fodelta`、外来源与祖先仓库检测、baseline 创建、
      diff name-status/files 解析、永不调用 restore/rollback；验证：单测/集成测试覆盖新建/
      已存在外来源/祖先仓库/权限失败
- [x] 7.4 实现 CheckpointManager：按 cwd 互斥锁、ensure_baseline、commit_turn（记录
      `actforce:checkpoints` 含 oid/parent/turn/afterEntryId/files、空变更跳过）、reconcile
      重启恢复 commit 与 entry 间隙；验证：单测覆盖并发会话同 cwd 串行、空提交、reconcile
- [x] 7.5 接入会话生命周期：首次 prompt 前 baseline；run 结算（完成/失败/abort）后 commit_turn；
      afterEntryId 取最终 assistant entry；失败不破坏对话；验证：集成测试覆盖首轮基线与每轮
      文件记录、abort 后仍记录、工具/bas shell 修改
- [x] 7.6 snapshot 与事件接入：会话详情返回 `turnCheckpoints`；commit 成功向 `agent:<id>` 发布
      `turn_checkpoint`；重启后读取仍一致；验证：路由集成测试覆盖事件与快照一致
- [x] 7.7 实现 artifact 服务端聚合与缓存：合并 7.1 来源 + checkpoint files，`missing` 磁盘
      检查、optional leafId 分支过滤、revision 缓存/轻量刷新、仅安全 allowed roots 下可预览；
      验证：集成测试覆盖 leaf 过滤、missing、rename、缓存失效、路径越权拒绝
- [x] 7.8 实现 `GET /api/sessions/{id}/artifacts?leafId=` 路由与无 identity 校验；验证：集成
      测试覆盖完整 JSON 字段与 404
- [x] 7.9 实现前端 artifact 本地聚合与合并：从当前 transcript 提取工具/engine artifact、
      与 snapshot `turnCheckpoints` 合并、按 afterEntryId 分轮；验证：node 单测覆盖去重/状态
      更新/轮次归属
- [x] 7.10 实现右侧 ArtifactPane 会话列表：保持现有边框/标题/宽度/开关外观，打开时列出服务端
      合并后的 artifacts，区分 missing/renamed、空态、loading/错误，选中条目在面板内复用
      `FilePreviewPane` 预览，支持消息附件直接打开；不实现 diff view；验证：组件逻辑/烟测
- [x] 7.11 实现回答下方轮次文件 chips：按 afterEntryId 展示本轮文件、超限折叠/展开、点击
      打开右侧预览并选中，兼容无 checkpoint/仅工具写入；验证：逻辑测试 + 烟测
- [x] 7.12 fodelta 打包与运行时发现：随包/构建脚本加入 fodelta 可执行及许可/NOTICE，接入
      桌面资源路径与 `FODELTA_BIN` 覆盖，CI 探测版本；验证：桌面构建产物可探测，缺二进制时
      会话仍可用、artifact 使用工具来源并有可诊断状态
- [x] 7.13 Gate M7：工具/脚本改文件后每轮 checkpoint 记录与 turn chips 正确；artifact 列表/
      预览/missing/rename 正常；无 diff 接口/UI；fodelta 缺失降级路径测试通过

## 8. AgentCore 兼容引擎

- [x] 8.1 定义引擎适配接口与注册表：prompt/命令、事件广播、会话写入、running/abort 状态、
      `actforce:backend` entry 选择（默认 quickpi）、运行中切换拒绝；验证：单测覆盖选择/默认/
      切换锁定
- [x] 8.2 实现 AgentCore adapter 文本链路：复用现有 `ChatLoop`/步骤执行与 skills，prompt 写
      user entry、文本 delta 映射 `message_update`、结束写 assistant message entry；验证：
      faux/测试脚本产出标准事件与 v3 entries
- [x] 8.3 实现 AgentCore 过程链路：step 状态发 `process_update/process_end` 扩展事件，结束后
      写 `actforce:process` custom message entry，读取时投影为过程条目；验证：单测覆盖流式
      过程事件与历史投影
- [x] 8.4 实现 AgentCore 附件/产物映射：旧 `Attachments`/Artifact/ContextKind 输出写入消息
      内容或 engine artifact 来源；验证：触发附件脚本后 snapshot/artifacts API 可读
- [x] 8.5 实现 AgentCore 模型/设置映射：现有模型/skill 配置解析、模型切换/思考/工具设置的
      支持与限制（记录不支持项并返回明确错误）；验证：单测覆盖配置解析与命令拒绝/成功
- [x] 8.6 实现 AgentCore 生命周期与重启：运行中断/失败状态写清楚、无 live 进程时查询与列表
      正确显示 interrupted/error；验证：集成测试覆盖启动/abort/重启打开
- [x] 8.7 清理 AgentCore 直接读写 SQLite messages / 旧 `ChatEvent` 发射路径，只保留通过适配
      层写会话文件；验证：全局搜索无旧路径，workspace 测试通过
- [x] 8.8 Gate M8：QuickPI 与 AgentCore 在同一会话列表/渲染/模型选择下切换运行，AgentCore
      历史可重开、过程可简化展示

## 9. codemode、MCP 与 subagent profile

- [x] 9.1 工具注册表模块化：内置工具+skills+MCP+codemode+Agent 子代理工具统一装配，按
      `actforce:tool-selection`/预设/只读限制过滤 active tools；验证：单测覆盖各预设与权限过滤
- [x] 9.2 移植 codemode 工具与执行环境（含源码/脚本模型）；嵌套工具调用使用
      parentToolCallId 与子 id；验证：faux 测试覆盖嵌套调用成功/失败/权限拒绝
- [x] 9.3 codemode 事件裁剪：客户端/服务端按 Pi Star 规则省略嵌套重复事件、截断 calls snapshot
      与省略计数，服务端体积保护；验证：wire 单测覆盖嵌套事件过滤/截断
- [x] 9.4 MCP 接入：复用现有 MCP 配置/凭据来源，向会话工具注册表注入 MCP 工具、映射 schema/
      调用结果/isError/错误；MCP 配置不写入会话文件；验证：mock MCP server 集成测试覆盖成功/
      超时/错误/断连
- [x] 9.5 MCP 生命周期与工具切换：连接建立/重建、会话工具列表刷新、配置变更后新会话生效或
      按定义重载；验证：集成测试覆盖重启/断连恢复与工具调用
- [x] 9.6 subagent profile 配置模型与 API：定义 profile（名称/prompt/tool 白名单或黑名单/
      写权限/模型与思考覆盖）、存储与校验、设置页最小管理接口/UI 或先 API；验证：单测覆盖
      配置校验与合并规则
- [x] 9.7 Agent 子会话运行时：创建 child session（header parentSession、继承 cwd、profile 应用
      模型/思考/tools）、写入 status/result entries、`get_subagent_result`；验证：faux 测试覆盖
      子会话文件结构/结果读取
- [x] 9.8 子代理控制：`stop_subagent`/`resume`/own-child 校验、运行中/结束状态、子会话删除
      与父会话索引 relation、重启后 stale 状态修正；验证：集成测试覆盖越权拒绝/停止/恢复/
      重启
- [x] 9.9 子会话列表/展示决策：若首版需要最小 Agents 入口，提供父子会话列表/打开能力；否则
      保留索引/API 与后续扩展点；验证：与评审结论一致并记录
- [x] 9.10 Gate M9：codemode 嵌套工具、mock MCP 工具、子代理 profile 会话在 UI 简化过程/历史
      中可运行并可重开

## 10. 清理、打包、文档与验收

- [x] 10.1 删除死代码与旧依赖：旧 chat 模块、旧 `ChatEvent`/`StepStatus` 兼容层（若不再使用）、
      旧前端 API/WS 代码、旧 tests/fixtures；确认无遗留 identity 依赖在 chat/project/file 路径；
      验证：workspace `cargo fmt/check/clippy` 与前端构建通过
- [x] 10.2 更新文档：README、会话数据结构/目录布局、HTTP/事件契约文档、fodelta 随包与降级说明、
      单用户边界、开发/测试指南；验证：文档路径与代码一致
- [x] 10.3 CI 与自动化：补充 Rust 单测/集成测试、前端 node 逻辑测试、fodelta 可用/缺失矩阵、
      构建产物检查；验证：CI 全绿且不依赖人工步骤
- [x] 10.4 完整验收矩阵：项目/会话/附件/工具调用/结构化事件/简化处理过程/每轮 checkpoint/
      artifact 列表与预览/missing+rename/历史分页/断线重连/重启恢复/compaction+队列/模型思考
      工具切换/AgentCore/codemode/MCP/subagent/双语言；验证：脚本/清单全部通过并记录结果
- [x] 10.5 桌面/发布包验证：三平台或当前构建目标打包检查 fodelta 与前端资源、启动服务、
      数据目录布局、无 Node 运行时依赖；验证：安装包烟测通过
- [x] 10.6 更新 CHANGELOG 并按流程归档 openspec 变更；验证：变更记录与归档命令完成
