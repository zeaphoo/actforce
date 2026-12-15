# Proposal

> **口径已修订**（见 `docs/support-channels.md` 与 `0007_support`）：最终只落地 4 张表
> （`connectors` / `external_contacts` / `support_cases` / `outbox`）+ `channels.settings` +
> `channel_messages.external_id`；无 `support_*` 前缀的 inbox/agents/refs/faq/widget 表，无坐席 ACL。
> 下文保留了最初设计，实现以代码与 `docs/support-channels.md` 为准。

## Why

ActForce 的产品叙事是「agent 直接触达客户，不经过人转述」，但当前 `channels` 只有内部团队
语义（`chat` / `dm` / `group_dm` / `category`，`crates/actforce-core/src/channels/models.rs`），
没有任何面向外部客户的渠道。客服/工单/FAQ 是第一条需要真实外部渠道的业务线，缺了它，
agent 的「连接」这一步没有落点。

本变更**依赖 `add-channel-threads`**：收件箱是频道，工单是线程。
如果没有线程层，工单只能做成频道，`channels` 会随工单量线性膨胀——
这是本变更明确要避免的形状。

同时，现有基础设施已经为这件事铺好了路，只差一层外部渠道适配：

- `channel_events` 是持久 append-only 日志，天然承载「外部消息进来 → 界面实时可见 → 断线补齐」；
- `client_msg_id` 部分唯一索引天然承载「外部消息 ID 去重」；
- 线程层（`add-channel-threads`）天然承载「一个收件箱里的 N 个客户会话」；
- `sender_kind` 已经区分 `user` / `agent` / `system`，只缺「外部联系人」一档；
- `ChannelVisibility` 与 `ThreadVisibility` 两个 seam，正好承载「坐席才看得到收件箱与工单」；
- agent loop（`ChatLoopManager`）与知识库已存在，客服自动应答不需要新引擎。

为什么第一期只做**邮件 + Web Widget**：

- 两者都是**双向**的（能收也能回），不需要平台资质审核，装上就能用；
- 覆盖「客户邮件找上门」与「官网/文档站自助咨询」两条最高频路径；
- 飞书 / 企业微信涉及外部用户的能力受平台侧限制（见 `design.md` §6），需要更长的验证周期；
- 通用入站 Webhook **不做**：只能入不能出，不是渠道，只是事件投递。

## What Changes

- `ChannelKind` 新增 `support`（客服收件箱）一种类型，能力矩阵声明
  `channel_messages = threads_only`、`threads = posts`、`presentation = thread_list`；
  工单是它下面的线程，`support_cases` 以 `thread_id` 为主键挂 1:1 侧表。
  **不新增 `support_case` 频道类型，也不给 `channels` 加 `parent_id`。**
- `SenderKind` 新增 `contact`（外部联系人）。`sender_kind` 的 CHECK 由
  `add-channel-threads` 的迁移一并去掉，本变更只加 Rust 枚举值。
- 新增模块 `crates/actforce-core/src/channels/support/`：
  - `inboxes.rs` / `cases.rs` / `contacts.rs` / `faq.rs` / `agents.rs`：客服域模型与路由；
  - `connectors/`：`Connector` trait + 注册表 + `email` / `web_widget` 两个 provider；
  - `outbox.rs`：出站投递队列（重试、退避、死信、单飞）；
  - `reply.rs`：FAQ 命中 → agent 生成 → 自动发送或草稿，含工具白名单与输出过滤；
  - `worker.rs`：连接器守护任务（IMAP 轮询、outbox 消费、健康探测）。
- 迁移 `0007_support.{up,down}.sql`：新增 `support_inboxes`、`support_agents`、
  `support_connectors`、`support_contacts`、`support_cases`（`thread_id` 主键）、
  `support_external_refs`、`support_outbox`、`support_faq`（含 FTS5）、
  `support_widget_sessions`；不改 `channels` 与 `channel_messages` 的结构。
- 新增 REST：`/api/support/inboxes/*`、`/api/support/connectors/*`、`/api/support/cases/*`、
  `/api/support/faq/*`、`/api/support/hooks/*`（provider 回调）。
- 新增公开（无身份）端点：`GET /widget/{public_key}`、`GET /widget/widget.js`、
  `/api/support/widget/{public_key}/*`（session / messages / ws）；这些路径 MUST 加入
  `entitlement_guard` 的公开白名单，并配独立限流。
- 客服频道的可见性由两个 seam 实现：`SupportVisible`（收件箱只对坐席与管理员可见）与
  `SupportThreadVisibility`（工单对 inbox 坐席、被指派人与管理员可见）；集合只到收件箱粒度，
  **不随工单量增长**。
- 统一发件路径：客服线程的消息只能通过 `POST /api/support/cases/{id}/messages` 发送
  （消息 + outbox 同事务）；通用 `POST /api/threads/{tid}/messages` 对 `kind='support'`
  的频道返回 400，防止绕过投递。
- 前端新增最小面：`/support` 页面（收件箱列表 / 工单列表 / 会话 / 回复框）、
  客服设置（connector、FAQ、坐席、widget 嵌入码）；widget 自身是内嵌的单文件 HTML/JS，
  不经 vite 构建，不影响打包流程。
- Entitlement：`support.basic`、`connector.email`、`connector.web_widget` 进入
  `COMMUNITY_FEATURES`；`connector.feishu`、`connector.wecom_kf` 留给私有版本。

## Capabilities

### New Capabilities

- `support-channels`: 客服频道（inbox）、工单（case）、联系人、坐席、FAQ、AI 应答策略与人工接管、
  可见性、统计与保留。
- `channel-connectors`: 连接器模型与能力声明、入站归一化与幂等、出站投递队列、
  凭据加密、邮件（IMAP/SMTP）、健康与限流、拒绝单向 Webhook。
- `support-widget`: 可嵌入的公开 Widget：加载、匿名会话与令牌、Origin/CSP、消息与实时、
  限流与滥用防护、签名附件、公开路径的最小暴露面。

### Modified Capabilities

<!-- 无：openspec/specs 仍为空。对 `channels` 的扩展（新 `support` kind、`contact`
     发送者、两层可见性）以 ADDED Requirements 形式写进 `support-channels`，归档时一并合入。 -->

## Impact

- **数据库**：新增 `0007_support.{up,down}.sql`；不改 `channels` 与 `channel_messages`
  结构（`thread_id` 与去 CHECK 由 `add-channel-threads` 完成）。回滚必须能在已有工单的库上往返。
- **前置变更**：`add-channel-threads`（线程、能力矩阵、`channel_messages.thread_id`）。
  本变更在其之上实现，两个变更可分别验收。
- **后端**：新增 `channels/support/`（约 8 个文件 + `connectors/` 子模块）；`channels/mod.rs`
  增加 state 与 worker 启动；`app.rs` 挂载 `/api/support`、`/widget`；`entitlement_guard`
  增加公开路径。
- **依赖**：新增 `async-imap`（或 `imap`）、`mail-parser`、`lettre` 三项纯 Rust 依赖；
  其余（`reqwest`、`serde`、`sha2`、`hmac`、`base64`、`aes-gcm` 或 `chacha20poly1305`、
  `jieba-rs`）已在或属常用密码学依赖。桌面随包仍只有一个二进制，无新增外部命令行工具。
- **接口**：新增 `/api/support/*` 与 `/api/support/widget/*`（公开）；`/widget/*`（静态）；
  既有 `/api/channels/*` 行为不变，仅新增 `support` 一种 kind；客服线程的通用发消息接口被关闭。
- **前端**：新增 `pages/SupportPage.jsx`、`components/support/*`、`/support` 路由与导航项；
  widget 为 `include_str!` 内嵌资源，`web/` 构建产物不变。
- **安全**：新增公网可达的匿名端点、凭据加密存储、附件签名 URL、限流与 Origin 校验；
  这些是本变更的主要风险面，见 `design.md` §7。
- **非目标**：单向 Webhook 连接器、Slack/Discord、飞书与企业微信的**实现**（只做设计与任务
  拆分）、淘宝/拼多多/抖店等平台电商 IM、多租户、工单 SLA 自动升级、坐席排班、
  语音/电话、widget 的富媒体与文件预览增强。
