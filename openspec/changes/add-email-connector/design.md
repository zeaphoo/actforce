# Design

## Context

**已有（`0007_support` + `channels/support/`）**

| 组件 | 位置 | 状态 |
|---|---|---|
| 收件箱 = `channels.kind='support'`，设置在 `channels.settings`（`SupportSettings`） | `channels/kinds.rs`、`support/store.rs` | ✅ |
| 工单 = `threads` + 1:1 侧表 `support_cases`（`channel_id` / `contact_id` / `last_activity_at` / `closed_at` / `close_reason`） | `support/store.rs` | ✅ |
| 外部联系人 `external_contacts`、连接器 `connectors`、出站队列 `outbox` | `0007_support.up.sql` | ✅ 表已建 |
| `channel_messages.external_id`（外部消息 ID，部分唯一索引） | `0007_support.up.sql` | ✅ 列已建 |
| 收件箱 / 工单 / 消息 / 备注 / 统计 REST | `support/routes.rs` | ✅ |
| 收件箱设置（含 `thread_silence_minutes` 默认 60480） | `support/store.rs`、`kinds.rs` | ✅ |
| 工单可见性 | 普通频道语义（工作区可见，无坐席名单/ACL） | ✅ |

**缺（本变更补齐）**：`SenderKind::Contact`、线程归并器、入站管道、connector 运行时、
凭据加密、connector REST、IMAP/MIME/SMTP 实现、附件落盘、outbox 消费、worker 调度、前端最小面。

**架构前提**：AI agent（或人）直接在 thread 里回复；**邮箱同步程序 = 把 thread 里非
`contact`/非 `system` 的消息发出去**。所以连接器只需要：
① 收（IMAP 轮询 → 入站管道）② 发（outbox → SMTP）。不需要坐席/负责人/审批/草稿。

**外部前提**：邮件是出站连接（IMAP 拉、SMTP 发），不需要公网入口，不受 `add-openfront-service` 影响。

## Goals / Non-Goals

**Goals**

- 端到端闭环：客户发邮件 → 落到正确工单 → AI agent/人在 thread 回复 → 客户邮箱收到回信。
- 规则一句话：**同收件箱同联系人一条打开工单，静默 42 天开新单**；直接回复旧邮件仍归旧单。
- 失败可解释：outbox 有状态与重试，connector 有健康字段，凭据不落日志。
- 并发安全：唯一索引兜底，不靠「先查再插」。

**Non-Goals**

- AI 是否/如何回复（由 agent 侧变更负责；本变更把入站消息落到 thread 即可）。
- 人工坐席/权限名单、工单指派、优先级、SLA、FAQ、草稿。
- widget 公开入口、飞书/企微/淘宝、多邮箱别名合并、按主题拆分线程。
- DKIM 签名、IMAP IDLE、发信配额、退信自动处置、授权分级（entitlement）。

## Decisions

### 1. 线程归并：同联系人一条打开工单

归并键 = **`(support_cases.channel_id, support_cases.contact_id)`**；
contact 的 `external_key = "email:" + 小写地址`（`external_contacts(channel_id, external_key)` 唯一）。
跨收件箱不合并。

「打开」= `closed_at IS NULL`；窗口 = `channels.settings.thread_silence_minutes`
（默认 **60480 分钟 = 42 天**，`0` = 永不复用）。

### 2. 判定顺序（每封入站邮件）

```text
1. 幂等：Message-ID 已存在于 channel_messages.external_id → 直接返回既有消息
2. 回信命中：In-Reply-To / References 中任一 Message-ID 命中 channel_messages.external_id
     → 归入该消息所属工单；若工单已关闭 → 重开（清 closed_at / close_reason）
     → 不受窗口限制
3. 同联系人打开工单（closed_at IS NULL）
     → 窗口内：复用，更新 last_activity_at
     → 超出窗口：旧工单 closed_at=now, close_reason='inactive'，新建工单
4. 没有打开工单 → 新建工单
```

### 3. 状态矩阵

只有一个维度：`closed_at IS NULL`（打开）/ 非空（关闭）。

| 旧工单 | 窗口内 | 超出窗口 | `In-Reply-To` 命中 |
|---|---|---|---|
| 打开 | 复用 | 关闭旧单（inactive）→ 新单 | 复用（已打开则不变） |
| 已关闭 | 新单 | 新单 | **重开**并复用 |

`close_reason ∈ {manual, inactive}`（`manual` 来自 `PATCH /api/support/cases/{id} {status:"closed"}`）。

### 4. 并发安全：部分唯一索引

```sql
CREATE UNIQUE INDEX ux_support_cases_open_contact
    ON support_cases(channel_id, contact_id) WHERE closed_at IS NULL;
```

插入新单撞索引 ⇒ 说明另一个 worker 抢先建了：回滚事务、重查该联系人的打开工单并复用（限 2 次重试）。

### 5. 静默窗口配置

- 字段在 `channels.settings`（`SupportSettings.thread_silence_minutes`），默认 60480（42 天）；
- 允许范围 `0..=525600`（越界 400 `invalid_settings`）；
- 通过 `PATCH /api/support/inboxes/{id}` 修改；`PATCH /api/channels/{id}` 对 support 拒收 `settings`。

### 6. 联系人身份

- `external_key = "email:" + 地址小写`（不剥 `+tag`）；
- 联系键取 `From`；回复地址取 `Reply-To` → `external_contacts.reply_to`（无则用 `email`）；
- 显示名取 `From` 显示名（无则用地址本地部分）；
- 邮件地址非法/缺失 → 丢弃，不建单；
- 不写 `user_identities`。

### 7. `SenderKind::Contact` 与 `channel_messages.external_id`

- `SenderKind` 新增 `Contact`；`sender_id = external_contacts.id`；`sender_name` 快照；
- 入站消息 `external_id = Message-ID`（缺失时用稳定兜底键派生）；唯一索引 `(channel_id, external_id)`；
- 出站 `Message-ID` 确定性生成 `<{message_id}@{from_domain}>`，写回该消息的 `external_id`；
- 因此客户回信里的 `In-Reply-To` 用一条 `WHERE channel_id = ? AND external_id IN (...)` 即可定位，
  不需要额外的映射表；
- 客人的消息永不产生出站任务（`sender_kind = contact` 不入队）。

### 8. 入站线程的 owner

`threads.owner_identity_id` 是 `NOT NULL`（无 FK）。入站没有登录身份 → 取收件箱频道的
`owner_identity_id`；为空时用哨兵 `system`。可见性不依赖 owner，因此无副作用。

### 9. 入站管道与事务

```
BEGIN
  UPSERT external_contacts (channel, "email:addr", display_name, email, reply_to)
  线程解析（§2）→ 复用 / 重开 / 关闭旧单+新建 / 新建
  INSERT channel_messages (thread_id=case, sender_kind='contact', sender_id=contact_id,
                           sender_name, content, attachments, external_id=Message-ID)
  UPDATE threads SET last_message_id, message_count+1, updated_at
  UPDATE support_cases SET last_activity_at=now, updated_at=now
  INSERT channel_events ('message.create', channel_id=inbox, data.thread_id=case)
COMMIT
hub.broadcast(event)
```

两层幂等：`channel_messages.external_id` 唯一索引（消息级）+ 步骤 1 的显式查重（业务级）。
并发/重复投递返回既有消息，不重复发事件、不动 `last_activity_at`。

### 10. 邮件过滤（不建单）

`Auto-Submitted: auto-replied|auto-generated`、`Precedence: bulk|junk|list`、`List-Id`、
`X-Auto-Response-Suppress`、`multipart/report` 或 `mailer-daemon@`/`postmaster@`（退信）、
`From == connector 自己的邮箱地址`（自发循环）、无正文且无附件、发件人地址非法。
命中 → 丢弃并 debug 日志，绝不自动回复。

### 11. IMAP 轮询与游标

- 依赖 `async-imap`（tokio + rustls），**仅 TLS**（993 隐式或 STARTTLS），拒绝明文；
- 每 connector 一个轮询任务，默认 30s/轮（`config.poll_interval_secs`，最小 10s）；
- 游标存 `connectors.config`：`{"uid_validity": 123, "last_uid": 456}`，不新增列；
- 每轮 `SELECT INBOX` → `UID FETCH <last_uid+1>:* (BODY.PEEK[])`，按 UID 升序 ≤50 封；
- `UIDVALIDITY` 变化 → 重建游标并只依赖 `external_id` 幂等重扫最近 ≤200 封；
- 单封失败不阻塞整轮：记 `last_error`、`consecutive_failures += 1`，继续下一封；
- 成功：`status='healthy'`、`last_inbound_at=now`、`consecutive_failures=0`；失败：`status='error'`，
  退避（30s → 5m）。

### 12. MIME 解析

- RFC 2047 编码字；`multipart/alternative` 优先 `text/plain`；
- 仅 HTML 时用 `html2text` 转纯文本并保留链接 URL；**不落原始 HTML**；
- `cid` 内联图按 `attachments` 引用；附件超限记系统备注并跳过该附件，不丢整封；
- `subject` 剥 `Re:/Fwd:/回复:/答复:/转发:` 前缀；为空 → `（无主题）`；
- `Message-ID` 缺失 → `sha256(from + date + subject + body-hash)` 作为稳定兜底键。

### 13. 附件

- 落盘 `<data_root>/support/files/<channel_id>/<connector_id>/<message_id>/<filename>`；
  文件名净化（去分隔符、≤120、保留扩展名），禁止目录穿越；
- 单封 ≤25MB、单附件 ≤10MB，超限跳过该附件并写一条 `sender_kind='system'` 备注；
- 消息 `attachments` 存 `{filename, size, mime, url}`，`url = GET /api/support/files/{token}`
  （HMAC-SHA256 签名，TTL 10 分钟，payload 含 message_id + filename；读取校验工单可见性）；
- 出站附件从同一目录读回，超过 provider 上限拒绝（`attachment_too_large`）。

### 14. 出站 outbox 状态机

表结构（`0007_support` 已建）：`message_id PK, connector_id, thread_id, state, attempts,
next_attempt_at, locked_at, last_error, sent_at, created_at`。

```
pending ──claim──> sending ──ok──> sent
   ▲                  │
   └──backoff──failed─┘
                      └──> dead（10 次 或 24h）
```

- **入队时机**：`support_cases.connector_id` 非空时，写一条非 `contact`/非 `system` 的消息
  （agent 或人）就入队；**与写消息同一事务**；
- **单飞**：同工单同一时刻只允许一条 `sending`（服务层用事务 + 唯一临时状态，或在 SQLite 上
  用「同一 thread 只取最老的一条 pending」），保证回复顺序；
- **退避**：`5s → 15s → 60s → 5m → 30m → 2h → 6h`，10 次或 24h 进 `dead`；
- **锁超时**：claim 时写 `locked_at = now`、`state='sending'`；回收任务把
  `state='sending' AND locked_at < now - 5m` 的行改回 `pending`（`locked_at = NULL`），
  这样进程崩溃不会让回复永远停在发送中；
- **成功**：`state='sent', sent_at=now`，更新 connector `last_outbound_at`；
- **失败**：`attempts+1`、`last_error`（脱敏）、`next_attempt_at = now + backoff`、`state='failed'`。
- 内部备注（`sender_kind='system'`）永不入队。

### 15. SMTP 发信

- `lettre`（async + rustls）；`From` = `config.from_address`（必须与 SMTP 账号一致或声明为已验证别名，
  否则 `invalid_from_address`）；`To` = 联系人的 `reply_to` 或 `email`；
- 头部：`Message-ID: <{message_id}@{from_domain}>`（写回 `channel_messages.external_id`）、
  `In-Reply-To` / `References`（该工单最近一条入站消息的 `external_id`）、
  `Subject: Re: {subject}`（不重复堆叠 `Re:`）、`X-ActForce-Case: {thread_id}`、
  `Auto-Submitted: auto-replied`（仅自动回复时，通过 payload/agent 标记）；
- 正文纯文本 + 可选 HTML；引用最近一条 ≤20 行；附件从文件目录读回；
- **不做 DKIM 签名**（文档要求用户用企业邮/中继并配 SPF/DKIM）。

### 16. 凭据加密与脱敏

- `connectors.secrets` AEAD（`chacha20poly1305`，XChaCha20-Poly1305），密文 `v1:<base64(nonce||ct)>`，
  AAD 绑定 `connector_id`；
- 密钥来源：`ACTFORCE_SECRET_KEY`（32 字节 base64）→ 数据目录 `secrets.key`（首次生成，0600）
  → 否则创建 connector 返回 500 `secret_key_missing`；
- API 返回 `secrets` 永久脱敏占位（只体现是否已配置）；更新按字段覆盖；
- `last_error`、日志、错误响应全部过脱敏（禁止明文密码）。

### 17. Connector REST 与权限

```text
GET    /api/support/inboxes/{inbox_id}/connectors
POST   /api/support/inboxes/{inbox_id}/connectors   {provider, display_name?, account_key?, config?, secrets?, enabled?}
GET    /api/support/connectors/{id}
PATCH  /api/support/connectors/{id}                 {display_name?, config?, secrets?, enabled?}
DELETE /api/support/connectors/{id}
POST   /api/support/connectors/{id}/test            {imap:{ok,error?}, smtp:{ok,error?}}（不发信）
POST   /api/support/connectors/{id}/rotate-secret
```

- 写操作限收件箱 owner 或管理员（复用 `require_inbox_manager`）；读要求收件箱可见；
- 创建校验 `provider` 已注册；`account_key` 撞 `ux_connectors_account` → 409 `mailbox_already_bound`；
- `POST …/test`：IMAP 登录 + `SELECT INBOX`，SMTP `EHLO` + `AUTH`，**不发送邮件**；
- `GET /api/support/connectors/{id}` 返回脱敏后的 `secrets`、完整 `config` 与健康字段。

### 18. Connector 框架

```rust
#[async_trait]
pub trait Connector: Send + Sync {
    fn provider(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;      // inbound: true, outbound: true
    async fn test(&self, cfg: &ConnectorConfig) -> Result<TestReport, ConnectorError>;
    async fn poll(&self, cfg: &ConnectorConfig, cursor: &mut Cursor)
        -> Result<Vec<Inbound>, ConnectorError>;
    async fn send(&self, cfg: &ConnectorConfig, out: &Outbound) -> Result<Receipt, ConnectorError>;
}
```

- 注册表 `BTreeMap<&'static str, Arc<dyn Connector>>`（编译期注册 `email`）；
- `Inbound`：`connector_id` / `external_message_id` / `contact{external_key, display_name, email, reply_to}`
  / `content` / `attachments` / `subject` / `sent_at` / `raw_meta`；
- `Outbound`：`to` / `subject` / `body` / `in_reply_to` / `references` / `attachments` / `auto_reply`。

### 19. 后台任务与监督

- 入站轮询：每个启用 connector 一个任务（30s/轮）；调度器每 60s 对账「应有任务集合」
  （新增/删除/启停/配置变更按 `updated_at` 重启）；
- outbox 消费：单任务循环，一次最多 claim 4 条（跨 connector），单条失败不影响其它；
- 优雅停机：停止 claim，等待在途发信 ≤5s；未完成的由锁超时回收；
- 日志字段：`channel_id` / `connector_id` / `thread_id` / 外部消息 id；不记正文与凭据。

### 20. 错误码

沿用 `{"code","message"}`：
`connector_not_found` / `invalid_provider` / `invalid_config` / `connector_test_failed` /
`mailbox_already_bound` / `secret_key_missing` / `invalid_from_address` /
`attachment_too_large` / `mailbox_auth_failed` / `smtp_auth_failed` /
`invalid_settings` / `payload_too_large` / `not_found`。

## 数据模型（已落地在 0007_support）

```sql
channel_messages.external_id TEXT
  + UNIQUE(channel_id, external_id) WHERE external_id IS NOT NULL

connectors(
  id PK, channel_id → channels, provider, account_key, display_name, enabled,
  config JSON, secrets TEXT /*AEAD*/, status, last_inbound_at, last_outbound_at,
  last_error, consecutive_failures, created_at, updated_at)
  UNIQUE(provider, account_key) WHERE account_key IS NOT NULL

external_contacts(
  id PK, channel_id → channels, external_key, display_name, avatar_url,
  email, reply_to, attributes JSON, blocked, first_seen_at, last_seen_at)
  UNIQUE(channel_id, external_key)

support_cases(
  thread_id PK → threads, channel_id → channels, connector_id → connectors SET NULL,
  contact_id → external_contacts, subject, last_activity_at,
  closed_at, close_reason, created_at, updated_at)
  UNIQUE(channel_id, contact_id) WHERE closed_at IS NULL

outbox(
  message_id PK → channel_messages, connector_id → connectors, thread_id → threads,
  state, attempts, next_attempt_at, locked_at, last_error, sent_at, created_at)
```

收件箱设置（`channels.settings`，`SupportSettings`）：`public_key`、`auto_reply`、
`greeting`、`offline_message`、`default_locale`、`thread_silence_minutes`。

## 关键流程

**入站（客户邮件）**

```text
IMAP worker (30s)
  └─ UID 增量（≤50/轮）→ MIME 解析 → 过滤（自动回复/退信/自发/空）
      └─ inbound::ingest
           ├─ 幂等：external_id 命中 → 返回
           ├─ threading::resolve：回信命中 → 打开工单（窗口内/超窗）→ 新建
           └─ 单事务：contact → case → message(contact, external_id) → 线程/工单更新 → event
                └─ commit 后 hub.broadcast
```

**归并（伪代码）**

```text
if let Some(thread) = resolve_by_in_reply_to(&chain) { reopen_if_closed(thread); reuse(thread) }
else if let Some(case) = open_case(channel, contact) {
    if case.last_activity_at > now - window { reuse(case) }
    else { close(case, 'inactive'); create_new() }   // 撞唯一索引 → 重查复用
} else { create_new() }
```

**出站（agent 或人回复）**

```text
写 channel_messages(sender_kind in user|agent, thread_id=case)
  └─ 同事务：UPDATE support_cases.last_activity_at/updated_at
             INSERT outbox(message_id, connector_id, thread_id, 'pending')
outbox worker（并发 4）
  └─ claim → Connector::send(SMTP) → sent / failed+退避 / dead
```

## 依赖与部署

- 新增依赖（全纯 Rust，rustls，不引 OpenSSL 与外部命令行）：
  `async-imap`（tokio + rustls）、`mail-parser`、`lettre`（tokio1 + rustls）、
  `chacha20poly1305`、`html2text`；
- 桌面随包仍单二进制；无公网端口需求；
- 配置：`ACTFORCE_SECRET_KEY`（可选，32 字节 base64），否则数据目录 `secrets.key`。

## Risks / Trade-offs

| 风险 | 缓解 |
|---|---|
| 共用邮箱（`hr@`）被并成一张工单 | 已知限制；42 天窗口自然分开；文档写明 |
| 窗口判断依赖 `last_activity_at` 准确 | 入站与 agent/人回复统一更新；单测覆盖 |
| 并发建单 | 部分唯一索引 + 撞索引重查复用；并发单测 |
| IMAP 服务器差异（UIDVALIDITY、Gmail、Exchange） | 重建游标只信任 `external_id` 幂等；重扫上限 200；失败不阻塞整轮 |
| 出站被拒（SPF/DKIM/From 不匹配） | `From` 强校验；`last_error` 脱敏展示；文档建议企业邮/中继 |
| 凭据泄露 | AEAD + 密钥与 DB 分离 + API 脱敏 + `last_error` 脱敏 + 日志白名单 |
| 附件撑爆磁盘/内存 | 单封 25MB、单附件 10MB、只存纯文本正文；超限跳过并记系统备注 |
| SQLite 单写锁下 worker 与请求争用 | 事务短小、批量 ≤50/轮、outbox 并发 4；`busy_timeout` 已有 |
| 邮件循环 | `From == connector 邮箱` 丢弃；`Auto-Submitted`/`Precedence`/`List-Id` 过滤 |

## Migration Plan

不改迁移（0007 已是最终形态）。代码按以下顺序落地：

1. `SenderKind::Contact` → 线程归并器 + 单测；
2. connector 框架 + 凭据加密 + connector REST；
3. 入站管道（`MockMailbox` 测试）→ IMAP + MIME + 附件；
4. outbox 消费（事务化入队）→ SMTP 发送；
5. worker 监督 → 前端最小面 → 端到端烟测（Mock + 真实邮箱各一轮）。

回滚：停用/删除 connector 即可停止收发；数据留在 `channel_messages` / `support_cases`，不丢。

## Open Questions

1. 重扫上限 200 封是否够？要不要「只看接入后的新邮件」开关？
2. 出站引用原文是否默认带上（当前默认引用最近一条 ≤20 行）？

> 已决议：`outbox.locked_at` 已直接加入 `0007_support`（`state='sending'` 的租约时间）。
