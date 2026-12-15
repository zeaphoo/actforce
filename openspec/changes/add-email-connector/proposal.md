# Proposal

## Why

`add-support-channels` 的前半部分已经落地：收件箱（`kind='support'` 频道，设置在
`channels.settings`）、工单（线程 + `support_cases` 侧表）、外部联系人、连接器与出站队列表
（`connectors` / `external_contacts` / `support_cases` / `outbox`）。但**没有一条外部消息进得来**：

- `SenderKind` 没有 `contact`，外部消息写不进 `channel_messages`；
- 没有 connector 运行时，没有 IMAP 拉取、没有 MIME 解析、没有 SMTP 发送；
- 没有入站管道，没有「同一个邮箱 → 同一个工单」的归并逻辑；
- 没有 outbox 消费，AI agent（或人）在 thread 里的回复发不出去。

邮件是第一期唯一不需要平台资质、且双向（能收也能回）的渠道。本变更打通闭环：
**客户发一封邮件 → 落到正确的工单 → AI agent（或人）在同一个 thread 里回复 →
同步程序把回复发回客户邮箱**。

同时明确线程规则：**同一收件箱内同一个邮箱地址就是同一条工单**，静默超过
**42 天**（`thread_silence_minutes = 60480`）没有活动才视为新问题、开新工单；
客户直接回复旧邮件（`In-Reply-To` / `References` 命中）仍归旧工单并重开。

## What Changes

（`0007_support` 已按最终形态落地：4 张表 + `channels.settings` + `channel_messages.external_id`。
本变更补代码，不再改表结构；如需列级调整另开迁移。）

- **`SenderKind::Contact`**：外部联系人消息的发送者类型；`store::create_message` 接受它，
  `sender_id = external_contacts.id`、`sender_name` 快照；不写 `user_identities`。
- **`channel_messages.external_id`**：入站/出站的外部消息 ID（`Message-ID`）。
  入站用它做幂等（`ux_channel_messages_external`）与 `In-Reply-To`/`References` 查找；
  出站 `Message-ID` 由本地 `message_id` 确定性生成（`<{message_id}@{from_domain}>`）并写回该列。
- **线程归并器**（`support/threading.rs`）：判定顺序 = 幂等 → 回信命中 → 同联系人打开工单
  （窗口内复用 / 超窗关旧开新）→ 新建；窗口来自 `channels.settings.thread_silence_minutes`
  （默认 60480；`0` = 永不复用）；并发由部分唯一索引 `ux_support_cases_open_contact` 兜底。
- **入站管道**（`support/inbound.rs`）：归一化 → 单事务（contact upsert → 工单解析 →
  message(`sender_kind='contact'`, `external_id`) → 工单/线程计数与 `last_activity_at` →
  `channel_events`）→ 提交后广播。
- **Connector 框架**：`Connector` trait（`provider` / `capabilities` / `test` / `poll` / `send`）
  + 注册表；首个实现 `email`。
- **凭据加密**：`connectors.secrets` 用 AEAD（`chacha20poly1305`）加密落库，
  AAD 绑定 `connector_id`；密钥来自 `ACTFORCE_SECRET_KEY` 或数据目录 `secrets.key`（0600）；
  API 永久脱敏，`last_error` 过脱敏。
- **Connector REST**：
  - `GET/POST /api/support/inboxes/{inbox_id}/connectors`
  - `GET/PATCH/DELETE /api/support/connectors/{id}`
  - `POST /api/support/connectors/{id}/test`（IMAP 登录 + SMTP EHLO/AUTH，不发送邮件）
  - `POST /api/support/connectors/{id}/rotate-secret`
  - 写操作限收件箱 owner 或管理员。
- **邮件入站（IMAP 轮询）**：`async-imap`（tokio + rustls，仅 TLS），
  `UIDVALIDITY` + `last_uid` 游标存 `connectors.config`，`BODY.PEEK[]`（不置 `\Seen`），
  单轮 50 封；`mail-parser` 解析 MIME（RFC 2047、`multipart/alternative`、HTML→纯文本、
  `cid` 内联图、附件）；过滤退信/自动回复/群发/自发/空邮件。
- **邮件出站（SMTP）**：`lettre`（async + rustls），`Message-ID` / `In-Reply-To` / `References`
  / `Subject: Re:` / `X-ActForce-Case` / `Auto-Submitted`；`From` 必须为已验证发件地址。
- **outbox worker**：状态机 `pending → sending → sent | failed → dead`，退避
  `5s→15s→60s→5m→30m→2h→6h`，10 次或 24h 进 `dead`，`attempts` / `last_error` 可观测。
  **发送对象 = support 线程里所有非 `contact`/非 `system` 的消息**（AI agent 与人的回复同等对待）。
  写消息与入队合进同一事务。
- **后台任务**：connector 轮询调度（30s/轮）、outbox 消费（并发 4）、每 60s 对账、优雅停机。
- **附件**：入站附件落盘（按 channel/connector 隔离），消息 `attachments` 引用；
  单封 25MB / 单附件 10MB；下载走 HMAC 签名 URL（TTL 10 分钟）。
- **前端最小面（在现有聊天页内）**：收件箱就是 `kind='support'` 的频道，已有
  `presentation: thread_list` 渲染卡片列表；本变更把「工单列表 / 新建工单 / 回复与备注 /
  关闭重开」接到 `/api/support/*`，并在频道头部增加 owner/admin 可见的客服设置面板
  （收件箱设置 + 邮件 Connector 表单）。**不新增 `/support` 页面或路由。**

## Capabilities

### New Capabilities

- `email-connector`: 邮箱通道端到端行为——线程归并（同联系人 + 42 天静默窗口）、
  入站幂等（`external_id`）与过滤、IMAP 轮询与游标、MIME 解析、附件、
  出站 outbox 与 SMTP 发信、凭据加密与脱敏、connector 管理与健康。

### Modified Capabilities

<!-- 无：openspec/specs 仍为空。扩展（sender_kind='contact'、external_id、connector REST）
     以 ADDED Requirements 写进 email-connector。 -->

## Impact

- **数据库**：不改迁移（`0007_support` 已含 `connectors` / `external_contacts` /
  `support_cases` / `outbox` / `channel_messages.external_id`）；
- **后端**：新增 `channels/support/{threading.rs, inbound.rs, outbox.rs, connectors/}`
  （`Connector` trait、`email/{imap,parse,smtp}.rs`、`mock.rs`）；`support/store.rs` 补
  `SenderKind::Contact` 路径与事务化入队；`support/routes.rs` 增 connector 路由；
  `support/mod.rs` 挂载与 worker 启动；`channels/models.rs` 增 `SenderKind::Contact`。
- **依赖**：新增 `async-imap`、`mail-parser`、`lettre`（async + rustls）、
  `chacha20poly1305`、`html2text`。全部纯 Rust、不引外部命令行工具，桌面随包仍单二进制。
- **接口**：新增 `/api/support/connectors/*`；`POST /api/support/cases/{id}/messages` 保持原样
  （多了 outbox 入队）；`sender_kind='contact'` 的工单消息对外只读。
- **前端**：新增 `web/src/lib/support.js`、客服设置面板与 Connector 表单组件；
  改造 `ChannelView`（`thread_list` 与工单面板对接到 support API）、`ChatSidebar`（新建客服收件箱）、
  `lib/channels/api.js`；不新增路由与页面。
- **非目标**：FAQ 检索、AI 自动应答策略（agent 是否/如何回复由另一变更负责，本变更只做收发）、
  人工坐席/权限名单、widget 公开入口（`add-openfront-service`）、飞书/企微/淘宝、
  多邮箱别名合并、按主题拆分线程、DKIM 签名、IMAP IDLE、发信配额与退信处置、授权分级。
