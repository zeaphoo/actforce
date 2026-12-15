# Proposal

## Why

`add-support-channels` 已经把客服域的数据层与工作台接口落了一半：收件箱（`kind='support'` 频道）、
工单（线程）、坐席、可见性 seam、工单消息与统计，以及 `support_connectors` /
`support_contacts` / `support_external_refs` / `support_outbox` 四张表。但**没有一条外部消息
进得来**：`SenderKind` 没有 `contact`，没有 connector 运行时，没有入站管道，没有 outbox 消费，
没有任何邮件协议实现。当前状态只能靠手工 curl 建单，产品上是不可用的。

邮件是第一期唯一不需要平台资质、且双向（能收也能回）的渠道，因此先把邮件打通：
一个真实客户发一封邮件 → 落在正确的工单里 → 坐席在 ActForce 里回复 → 客户邮箱收到回信。

同时，收件箱的线程归并规则需要重新确定。`add-support-channels` 的 `design.md` §11 原方案是
「`In-Reply-To`/`References` 优先 → 归一化主题 + 发件人 + 14 天 → `sha256(from+subject)`」，
主题归一化在真实邮件里很脆（转发、客户端改写主题、多语言前缀都会断链）。本变更改为按**联系人**归并：

- 同一个邮箱地址（同一收件箱内）默认就是同一个工单；
- 超过静默窗口（默认 **42 天**）没有活动，视为新问题，开新工单；
- 收到对旧邮件的直接回复（`In-Reply-To`/`References` 命中已知消息）时，仍归到那封邮件所属工单。

这样规则只有一条、可解释、可配置，也能覆盖「一个人隔了几个月又来问」的自然语义。

## What Changes

- **迁移 `0008_email_connector.{up,down}.sql`**：
  - `support_inboxes` 增 `thread_silence_minutes INTEGER NOT NULL DEFAULT 60480`（42 天；`0` = 永不复用）；
  - `support_cases` 增 `last_activity_at DATETIME`、`close_reason TEXT`；
  - 新增部分唯一索引 `ux_support_cases_open_contact ON support_cases(inbox_channel_id, contact_id)
    WHERE closed_at IS NULL`（一个联系人在一个收件箱里至多一条未关闭工单）；
  - 回填 `last_activity_at = updated_at`；
  - 不改 `channels` / `threads` / `channel_messages` 结构。
- **`SenderKind::Contact`**：外部联系人消息的发送者类型；`store::create_message` 接受它，
  `sender_id = support_contacts.id`、`sender_name` 由调用方快照传入；**不写 `user_identities`**。
- **线程归并器**（`support/threading.rs`）：幂等 → `In-Reply-To`/`References` 命中 →
  同联系人未关闭工单（窗口内复用 / 超窗关闭旧单开新单）→ 新建；状态矩阵覆盖
  `open` / `pending` / `resolved` / `closed`；并发靠唯一索引 + 重试保证只有一条活跃工单。
- **入站管道**（`support/inbound.rs`）：归一化 → 单事务（contact upsert → 工单解析 →
  message（`sender_kind='contact'`）→ `support_external_refs` → `channel_events`）→
  提交后广播；两层幂等（`support_external_refs` 唯一索引 + `client_msg_id = "email:<Message-ID>"`）。
- **Connector 框架**：`Connector` trait（`provider` / `capabilities` / `poll` / `send`）
  + 注册表；注册时校验 `inbound && outbound`（拒绝单向 provider）；首个实现 `email`。
- **凭据加密**：`support_connectors.secrets` 用 AEAD（`chacha20poly1305`）加密落库；
  密钥来自 `ACTFORCE_SECRET_KEY` 或数据目录 `secrets.key`（首次生成，0600）；
  API 永久脱敏，`last_error` 过脱敏。
- **Connector REST**：
  - `GET/POST /api/support/inboxes/{inbox_id}/connectors`
  - `GET/PATCH/DELETE /api/support/connectors/{id}`
  - `POST /api/support/connectors/{id}/test`（IMAP 登录 + SMTP EHLO，不发送邮件）
  - `POST /api/support/connectors/{id}/rotate-secret`
  - 权限：收件箱 owner 或管理员；创建接 `connector.email` 授权校验。
- **邮件入站（IMAP 轮询）**：`async-imap`（tokio + rustls，仅 TLS），
  `UIDVALIDITY` + `last_uid` 游标持久化在 connector `config`，`BODY.PEEK[]`（不置 `\Seen`），
  单轮 50 封；`mail-parser` 解析 MIME（RFC 2047、`multipart/alternative`、HTML→纯文本、
  `cid` 内联图、附件）；退信/自动回复/群发/自发过滤。
- **邮件出站（SMTP）**：`lettre`（async + rustls），头部
  `Message-ID` / `In-Reply-To` / `References` / `Subject: Re:` / `X-ActForce-Case` /
  `Auto-Submitted: auto-replied`（自动回复时），`From` 必须是已验证发件地址。
- **outbox worker**：状态机 `pending → sending → sent | failed → dead`，
  同工单单飞（`ux_support_outbox_inflight`）、退避 `5s→15s→60s→5m→30m→2h→6h`、
  10 次或 24h 进 `dead`、`locked_at` 超时回收；**发件路径把写消息与入队合进同一事务**
  （去掉 `send_case_message` 的 TODO）。
- **后台任务**：connector 轮询调度（30s/轮）、outbox 消费（并发 4）、每 60s 对账、优雅停机。
- **附件**：入站附件落盘（按 inbox/connector 隔离），消息 `attachments` 引用；
  单封 25MB / 单附件 10MB；下载走签名 URL（TTL 10 分钟）。
- **前端最小面**（`/support`）：收件箱切换、工单列表（状态/指派人/未读）、
  会话（复用 `@chat-ui`）、回复框、Connector 表单（含「测试连接」与凭据脱敏）。
- **entitlement**：`COMMUNITY_FEATURES` 增加 `support.basic`、`connector.email`。

## Capabilities

### New Capabilities

- `email-connector`: 邮箱通道的端到端行为——线程归并（同联系人 + 42 天静默窗口）、
  入站幂等与过滤、IMAP 轮询与游标、MIME 解析、附件、出站 outbox 与 SMTP 发信、
  凭据加密与脱敏、connector 管理与测试、健康与日志。

### Modified Capabilities

<!-- 无：openspec/specs 仍为空。对 support-channels 的扩展（`sender_kind='contact'`、
     线程归并、connector REST）以 ADDED Requirements 写进 email-connector。 -->

## Impact

- **数据库**：新增 `0008_email_connector.{up,down}.sql`（两个 ALTER + 一个部分唯一索引）；
  不动 `channels` / `threads` / `channel_messages`；`support_*` 表已由 0007 建立。
- **后端**：新增 `channels/support/{threading.rs, inbound.rs, outbox.rs, connectors/}`
  （`Connector` trait、`email/{imap,parse,smtp}.rs`、`mock.rs` 测试替身）；
  `support/store.rs` 补 `SenderKind::Contact` 与事务化入队；`support/routes.rs` 增 connector 路由；
  `support/mod.rs` 挂载与 worker 启动；`channels/models.rs` 增 `SenderKind::Contact`。
- **依赖**：新增 `async-imap`、`mail-parser`、`lettre`（async + rustls）、`chacha20poly1305`、
  `html2text`（或等价纯 HTML→文本）。全部纯 Rust、不引外部命令行工具，桌面随包仍单二进制。
- **接口**：新增 `/api/support/connectors/*`；`POST /api/support/inboxes/{id}/connectors` 收
  `provider` / `display_name` / `config` / `secrets`；`PATCH /api/support/inboxes/{id}` 允许
  `thread_silence_minutes`；`sender_kind='contact'` 的工单消息对外只读。
- **前端**：新增 `web/src/lib/support.js`、`web/src/pages/SupportPage.jsx`、
  `web/src/components/support/*`、`/support` 路由与 i18n。
- **非目标**：FAQ 检索与回答、AI 自动回复/草稿、widget 公开入口（由 `add-openfront-service`
  后续承接）、飞书/企业微信/淘宝、多邮箱别名合并、按主题拆分线程、DKIM 签名、
  IMAP IDLE、发信配额与退信处理策略。
