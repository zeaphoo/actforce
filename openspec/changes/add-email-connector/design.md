# Design

## Context

**已有（上一轮，`add-support-channels` 的前半部分）**

| 组件 | 位置 | 状态 |
|---|---|---|
| 收件箱 = `channels.kind='support'`，工单 = `threads`，消息 = `channel_messages` | `channels/support/` | ✅ |
| 可见性 seam：`SupportVisible` / `SupportThreadVisibility` | `channels/support/visibility.rs` | ✅ |
| 收件箱/坐席/工单/消息/备注/统计 REST | `channels/support/routes.rs` | ✅ |
| 侧表 `support_connectors` / `support_contacts` / `support_cases` / `support_external_refs` / `support_outbox` | `0007_support.up.sql` | ✅ 表已建 |
| `send_case_message` 在绑定 connector 时写 outbox | `support/store.rs` | ⚠️ 与消息**不在同一事务**（TODO） |

**缺（本变更要补齐）**：`SenderKind::Contact`、connector 运行时、入站管道、线程归并规则、
outbox 消费、IMAP/SMTP 实现、凭据加密、worker 调度、前端最小面。

**外部前提**：邮件是出站连接（IMAP 拉取、SMTP 发送），**不需要公网入口**，因此不受
`add-openfront-service` 影响，本期直接在 `actforce-core` 内实现。

## Goals / Non-Goals

**Goals**

- 端到端闭环：客户发邮件 → 落到正确工单 → 坐席在 ActForce 回复 → 客户邮箱收到回信。
- 线程规则一条话讲清：**同收件箱同联系人一条活跃工单，静默 42 天开新单**；
  直接回复旧邮件仍归旧单。
- 失败可解释：outbox 有状态机与退避，connector 有健康字段，凭据永远不落日志。
- 并发安全：不靠「先查再插」的运气，由数据库唯一索引兜底。

**Non-Goals**

- FAQ / AI 自动回复 / 草稿（`auto_reply` 固定 `off`，人工闭环优先）。
- widget 公开入口（OpenFront 后续承接）。
- 飞书 / 企业微信 / 淘宝 / 多邮箱别名合并 / 按主题拆分线程。
- DKIM 签名、IMAP IDLE、发信配额、退信自动处置、多租户。

## Decisions

### 1. 线程归并：同联系人一条活跃工单

归并键是 **`(inbox_channel_id, contact_id)`**；contact 的 `external_key = "email:" + 小写地址`
（`ux_support_contacts_key` 已有唯一约束）。跨收件箱不合并。

「活跃」= 工单未关闭（`closed_at IS NULL`），且 `last_activity_at` 距今不超过
`support_inboxes.thread_silence_minutes`（默认 **60480 分钟 = 42 天**）。

**为什么不用主题**：`design.md`（`add-support-channels` §11）原方案按
`Re:/Fwd:/回复:` 归一化主题，转发、客户端改写、多语言前缀都会断链，且无法覆盖
「同一个人隔几个月又来问同一个问题」与「同一个人换了主题」。按联系人归并规则更少、
可解释、不会因为主题噪声裂成多张单。

**代价**：共用邮箱（`hr@company.com`）会被并成一张单。本期接受并记为已知限制，
不提供「按主题拆分」开关（那会回到另一套复杂度）。

### 2. 判定顺序（每封入站邮件）

```text
1. 幂等：Message-ID 已存在（support_external_refs / client_msg_id）
     → 直接返回既有消息，不新建、不更新活动时间
2. 回信命中：In-Reply-To / References 任一 Message-ID 命中 support_external_refs(message)
     → 归入该消息所属工单
     → 若工单 closed / resolved：重开（status='open'，清 resolved_at / closed_at / close_reason）
     → 不受窗口限制：这是对旧邮件的直接回复，语义明确
3. 同联系人未关闭工单（closed_at IS NULL）
     → 在窗口内：复用它，更新 last_activity_at
     → 超出窗口：旧工单置 closed（close_reason='inactive'，写一条系统备注），
       新建工单（subject = 本封主题）
4. 没有未关闭工单 → 新建工单
```

`resolved` 在窗口内收到新邮件 → **重开为 `open`**（客户回了「没解决」，应回到原单）。
`closed`（人工关闭）后来信 → **总是新工单**；唯一例外是步骤 2 的直接回复命中。

### 3. 状态矩阵

| 旧工单状态 | 窗口内 | 超出窗口 | `In-Reply-To` 命中 |
|---|---|---|---|
| `open` / `pending` | 复用 | 自动 `closed`(inactive) → 新单 | 复用（同左，且重开） |
| `resolved`（`closed_at IS NULL`） | **重开** `open`，复用 | 自动 `closed`(inactive) → 新单 | 重开，复用 |
| `closed`（`closed_at IS NOT NULL`） | 新单 | 新单 | 重开，复用 |

不变式：`status = 'closed'` ⇔ `closed_at IS NOT NULL`；所有关闭路径都同时写
`closed_at` 与 `close_reason ∈ {manual, resolved, inactive}`。

### 4. 并发安全：部分唯一索引

「同一个联系人在同一个收件箱里至多一条未关闭工单」写进数据库：

```sql
CREATE UNIQUE INDEX ux_support_cases_open_contact
    ON support_cases(inbox_channel_id, contact_id)
    WHERE closed_at IS NULL;
```

处理一封邮件时若插入新单撞上该索引，说明另一个 worker 抢先建了：**回滚事务 → 重查该联系人的
未关闭工单 → 把消息挂到它下面**。`authored` 的工单解析函数因此是「尝试 + 有限重试（2 次）」，
不是「查了再插」。

同一工单并发插入两条消息没问题（不同 `Message-ID`）；`last_activity_at` 用 `max(now)` 更新。

### 5. 静默窗口配置

- 字段：`support_inboxes.thread_silence_minutes INTEGER NOT NULL DEFAULT 60480`（42 天）；
- `0` = 永不复用（每封新邮件一张单，等价于「按邮件拆分」）；
- 通过 `PATCH /api/support/inboxes/{id}` 修改，范围 `0..=525600`（1 年），越界 400 `invalid_thread_window`；
- 窗口判断在应用层用 UTC RFC3339 毫秒字符串比较（现有 `now_iso()` 格式统一，可直接 SQL 比较）。

### 6. 联系人身份

- `external_key = "email:" + 地址小写`（不剥 `+tag`；`+tag` 是用户自己的分类）；
- 联系键取 `From`；回复地址取 `Reply-To`，没有则 `From`，存 `attributes.reply_to`
  （`support_contacts.attributes` 已有 JSON 列，不新增列）；
- `display_name` 取 `From` 的显示名（没有则用地址本地部分）；
- 邮件地址为空/不合法（非 `addr@domain`）→ 丢弃并记 debug 日志，不建单；
- 同一个地址出现在不同收件箱 → 两个独立 contact、两张独立工单。

### 7. `SenderKind::Contact` 与入站消息

- `SenderKind` 新增 `Contact`，`as_str` / `parse` 双向；`create_message` 接受它；
- `sender_id = support_contacts.id`；`sender_name` 由调用方快照传入（显示名）；
- **不创建 `user_identities` 行**（外部联系人没有工作区身份），因此消息永不触发成员提及、
  永不进 `channel_reads` 的「我」判定之外的东西 —— 未读仍按现有 `channel_reads` 机制计算
  （`sender_id != me` 成立）；
- 入站消息 `client_msg_id = "email:" + Message-ID`（命中 `(channel_id, sender_id, client_msg_id)`
  唯一索引，第二层幂等）；
- 入站消息 `attachments` 走既有 `Attachment` 结构（`url` 指向签名下载路径，`filename`、`size`、`mime`）。

### 8. 工单 `owner_identity_id` 约定

`threads.owner_identity_id` 为 `NOT NULL`（无 FK）。入站没有登录身份：

- 取**收件箱（support channel）的 `owner_identity_id`**（创建收件箱的人）；
- 若该值为空（异常数据）用哨兵 `system`；
- 可见性不依赖 owner（`SupportThreadVisibility` 按坐席 / assignee / 管理员判定），
  所以哨兵不会泄露或收窄可见范围。

### 9. 入站管道与事务

```
BEGIN
  UPSERT support_contacts (inbox, "email:addr", display_name, email, last_seen_at)
  CASE 判定（§2）→ 复用 / 重开 / 关闭旧单+新建 / 新建（撞唯一索引则回滚重试）
  INSERT channel_messages (thread_id=case, sender_kind='contact', sender_id=contact_id,
                           sender_name, content, attachments, client_msg_id="email:<msg-id>")
  UPDATE threads SET last_message_id, message_count+1, updated_at
  UPDATE support_cases SET last_activity_at, last_inbound_message_id, updated_at
  INSERT support_external_refs (ref_kind='message', external_id=<Message-ID>, message_id=<local>)
  INSERT support_external_refs (ref_kind='thread', external_id=case.thread_id, thread_id=case)
  INSERT channel_events ('message.create', channel_id=inbox, data.thread_id=case)
COMMIT
hub.broadcast(event)
```

- **两层幂等**：`support_external_refs`（业务级，外部 Message-ID → 本地消息）与
  `channel_messages.client_msg_id`（消息级）；任一命中即视为已处理；
- `support_external_refs(ref_kind='thread')` 记录 `external_id = thread_id` 便于反查；
- 新建工单时 `threads::create_thread` 的事件与 `message.create` 事件都要进同一提交
  （或先建线程再写消息，事件在提交后按顺序广播）。

### 10. 邮件过滤（不建单的邮件）

命中任一即**不建单**（可记系统备注或 debug 日志，绝不自动回复）：

| 判据 | 说明 |
|---|---|
| `Auto-Submitted: auto-replied / auto-generated` | 自动回复 |
| `Precedence: bulk / junk / list` | 群发 |
| `List-Id` 存在 | 邮件列表 |
| `X-Auto-Response-Suppress` 存在 | Exchange 自动回复抑制 |
| `multipart/report` 或发件人 `mailer-daemon@` / `postmaster@` | 退信 |
| `From` 等于 connector 自己的邮箱地址 | 自发循环 |
| 无正文且无附件 | 空邮件 |

`From` 缺失或非法 → 直接丢弃（无法归并联系人）。

### 11. IMAP 轮询与游标

- 依赖：`async-imap`（tokio + rustls），**仅 TLS**（993 隐式 TLS 或 STARTTLS），拒绝明文；
- 每 connector 一个轮询任务，默认 30s 一轮（`config.poll_interval_secs`，最小 10s）；
- 游标存 `support_connectors.config`：`{"uid_validity": 123, "last_uid": 456}`；
  **不新增列** —— config 是 connector 私有 JSON，读写都在 connector 内；
- 每轮：`SELECT INBOX` → 比较 `UIDVALIDITY`：
  - 相同 → `UID FETCH <last_uid+1>:* (BODY.PEEK[])`，按 UID 升序处理，最多 50 封；
  - 变化 → 重建游标（`last_uid = 0`）并**只依赖 `Message-ID` 幂等**重扫最近 200 封，
    避免把整箱历史邮件导成工单（超过 200 封的旧邮件跳过并记一条系统备注）；
- `BODY.PEEK[]` 保证不改动邮箱里邮件的 `\Seen` 状态；
- 单封失败（解析异常）不阻塞整轮：记 `last_error`、`consecutive_failures += 1`，继续下一封；
- 成功一轮：`status = healthy`、`last_inbound_at = now`、`consecutive_failures = 0`；
- 连接/认证失败：`status = error`，指数退避重试（30s → 5m 上限），`last_error` 过脱敏。

### 12. MIME 解析

`mail-parser` 负责结构解析，规则：

- RFC 2047 编码字（主题与显示名）；
- `multipart/alternative` 优先 `text/plain`；只有 HTML 时用 `html2text` 转纯文本并**保留链接 URL**；
- **不落原始 HTML**（避免 XSS 与渲染分歧）：`channel_messages.content` 只存纯文本；
- `inline` 图片按 `cid` 关联到正文引用（`attachments` 里带 `content_id`）；
- 附件：单封合计 ≤ 25MB、单附件 ≤ 10MB，超限**记系统备注并跳过该附件**，不丢整封信；
- 主题：剥 `Re:/Fwd:/回复:/答复:/转发:` 前缀后作为新工单 `subject`；为空 → `（无主题）`；
- `Message-ID` 缺失 → 用 `sha256(raw headers + date + from + subject)` 合成稳定的
  `external_message_id`（保证重投幂等，不依赖服务器补 `Message-ID`）。

### 13. 附件存取

- 入站落盘目录：`<data_root>/support/files/<inbox_id>/<connector_id>/<message_id>/<filename>`；
  文件名做路径净化（去分隔符、限长 120、保留扩展名），禁止目录穿越；
- 写入 `channel_messages.attachments` 的 `url` 是**签名下载路径**
  `GET /api/support/files/{token}`（HMAC-SHA256，TTL 10 分钟，payload 含 message_id + filename）；
- 附件读取需校验请求者可见该工单（复用 `SupportThreadVisibility`）；
- 出站附件从 `file-service` 读回（或同一个 support 文件目录），超过 provider 上限时拒绝并在 UI 提示。

### 14. 出站 outbox 状态机

```
pending ──claim──> sending ──ok──> sent
   ▲                  │
   └──backoff──failed─┘
                      └──> dead（10 次 或 24h）
```

- **事务内入队**：`POST /api/support/cases/{id}/messages` 在同一事务里写消息 + 写 outbox
  （修掉 `send_case_message` 的 TODO）；这样「界面显示已发送」与「投递任务存在」同生共死；
- **单飞**：`ux_support_outbox_inflight`（`thread_id WHERE state='sending'`）保证同一工单
  同时只有一个在途投递，保持回复顺序；
- **退避**：`5s → 15s → 60s → 5m → 30m → 2h → 6h`，10 次或 24h 进 `dead`；
- **回收**：`sending` 且 `locked_at` 超过 5 分钟 → 回 `pending`（进程崩溃恢复）；
- `payload` 存 `{"kind":"reply"|"auto_reply"}`；`idempotency_key = "{connector_id}:{message_id}"`；
- 成功：`state='sent', sent_at=now`，更新 connector `last_outbound_at`；
- 失败：`attempts+1`、`last_error`（脱敏）、`next_attempt_at = now + backoff`、
  `state = failed`（下次可被 claim）或 `dead`；
- 内部备注（`sender_kind='system'`）永不入队；通用线程接口对 support 频道已 400。

### 15. SMTP 发信

- `lettre`（async + rustls），凭据来自 `secrets.smtp_{host,port,username,password}`；
- 地址：`From` 取 `config.from_address`（必须等于 SMTP 账号或已验证的发件地址，否则报错
  `invalid_from_address`）；`To` 取联系人 `attributes.reply_to` 或 `email`；
- 头部：
  - `Message-ID: <{uuid}@{from_domain}>`（落库到 `support_external_refs(ref_kind='message')`，
    使下一封回信能命中）；
  - `In-Reply-To` / `References`：取该工单最近一条**入站**消息的 `Message-ID`（由
    `support_cases.last_inbound_message_id` + `support_external_refs` 查得）及其 References 链；
  - `Subject: Re: {case.subject}`（已有 `Re:` 不重复堆叠）；
  - `X-ActForce-Case: {thread_id}`（便于排查与用户自建规则）；
  - `Auto-Submitted: auto-replied`（仅 `payload.kind == "auto_reply"`）；
- 正文：纯文本 + 可选 HTML；引用原文只引用最近一条、上限 20 行（避免线程越来越长）；
- 附件：`file-service` 读回，超限拒绝（`attachment_too_large`）并在 UI 提示；
- **不做 DKIM 签名**（超出本期），文档明确要求用户用企业邮/中继并配好 SPF/DKIM。

### 16. 凭据加密与脱敏

- `support_connectors.secrets` 用 `chacha20poly1305`（XChaCha20-Poly1305）加密落库，
  密文格式 `v1:<base64(nonce||ciphertext)>`；AAD 绑定 `connector_id`（防密文搬运）；
- 密钥来源优先级：`ACTFORCE_SECRET_KEY`（32 字节 base64）→ 数据目录 `secrets.key`
  （首次生成，权限 0600）；都拿不到时创建 connector 返回 500 `secret_key_missing`；
- API 返回 `secrets` 永久脱敏为 `{"smtp_password":"***","imap_password":"***"}` 形状的占位，
  只暴露「是否已配置」；更新凭据按字段覆盖（未提供的字段保持原值）；
- `last_error`、日志、错误响应全部过一遍脱敏（禁止出现密码/口令）。

### 17. Connector REST 与权限

```text
GET    /api/support/inboxes/{inbox_id}/connectors
POST   /api/support/inboxes/{inbox_id}/connectors     {provider, display_name?, config?, secrets?, enabled?}
GET    /api/support/connectors/{id}
PATCH  /api/support/connectors/{id}                   {display_name?, config?, secrets?, enabled?}
DELETE /api/support/connectors/{id}
POST   /api/support/connectors/{id}/test              连通性测试（不发送邮件）
POST   /api/support/connectors/{id}/rotate-secret    重新生成 webhook/回调密钥
```

- 写操作必须收件箱 owner 或管理员（`require_inbox_manager`）；读要求可见该收件箱；
- 创建时校验 `provider` 已注册、`capabilities().inbound && outbound`（否则 400
  `unidirectional_not_supported`）、`provider` 的 feature key 已授权（`connector.email`）；
- `POST …/test`：IMAP 登录 + `SELECT INBOX`，SMTP `EHLO` + `AUTH`（**不发送邮件**），
  返回 `{imap: {ok, error?}, smtp: {ok, error?}}`，错误信息脱敏；
- `GET /api/support/connectors/{id}` 只返回 `secrets` 脱敏后的占位、`config` 完整、
  健康字段 `status` / `last_inbound_at` / `last_outbound_at` / `last_error` / `consecutive_failures`。

### 18. Connector 框架

```rust
#[async_trait]
pub trait Connector: Send + Sync {
    fn provider(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    async fn test(&self, cfg: &ConnectorConfig) -> Result<TestReport, ConnectorError>;
    async fn poll(&self, cfg: &ConnectorConfig, cursor: &mut Cursor)
        -> Result<Vec<Inbound>, ConnectorError>;
    async fn send(&self, cfg: &ConnectorConfig, out: &Outbound) -> Result<Receipt, ConnectorError>;
}
```

- 注册表：`BTreeMap<&'static str, Arc<dyn Connector>>`（编译期注册 `email`）；
- `Inbound` 归一化结构：`connector_id` / `external_message_id` / `external_thread_key` /
  `contact`（`external_key`、`display_name`、`email`、`reply_to`）/ `content` / `attachments` /
  `subject` / `sent_at` / `raw_meta`；
- `Outbound`：`to`、`subject`、`body`、`in_reply_to`、`references`、`attachments`、`auto_reply`；
- 能力校验在注册表与 REST 双层执行（防止绕过 REST 直接建表）。

### 19. 后台任务与监督

- 入站轮询：每个启用 connector 一个任务，30s 一轮；调度器每 60s 对账一次
  「哪些 connector 应该有任务」（新增/删除/启停/配置变更），按 `updated_at` 重启；
- outbox 消费：单任务循环，一次最多 claim 4 条（跨 connector 并发），单条失败不影响其他；
- 单机 SQLite 不做分布式锁；任务间通过 DB 状态与唯一索引协调；
- 优雅停机：收到关闭信号后停止 claim、等待在途投递最多 5s（或直接让 `locked_at` 回收）；
- 清理：`support_external_refs` 随工单级联；`dead` outbox 计入指标（`support_outbox_dead`）。

### 20. 错误码

沿用 `{"code","message"}`：

`connector_not_found` / `invalid_provider` / `unidirectional_not_supported` /
`invalid_config` / `connector_test_failed` / `secret_key_missing` /
`feature_not_entitled` / `invalid_thread_window` / `invalid_from_address` /
`attachment_too_large` / `mailbox_auth_failed` / `smtp_auth_failed` /
`payload_too_large` / `not_found`。

## 数据模型（0008）

```sql
-- up
ALTER TABLE support_inboxes
    ADD COLUMN thread_silence_minutes INTEGER NOT NULL DEFAULT 60480; -- 42 天；0 = 永不复用

ALTER TABLE support_cases ADD COLUMN last_activity_at DATETIME;
ALTER TABLE support_cases ADD COLUMN close_reason TEXT;   -- manual | resolved | inactive

UPDATE support_cases SET last_activity_at = updated_at WHERE last_activity_at IS NULL;

-- 一个联系人在一个收件箱里至多一条未关闭工单（并发安全的不变式）
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_cases_open_contact
    ON support_cases(inbox_channel_id, contact_id) WHERE closed_at IS NULL;

CREATE INDEX IF NOT EXISTS ix_support_cases_contact
    ON support_cases(inbox_channel_id, contact_id, updated_at DESC);

-- down
DROP INDEX IF EXISTS ix_support_cases_contact;
DROP INDEX IF EXISTS ux_support_cases_open_contact;
-- ALTER TABLE ... DROP COLUMN 在 SQLite 3.35+ 支持；down 用重建表或 DROP COLUMN
```

> 注：`support_connectors.config` 存 IMAP 游标（`uid_validity` / `last_uid`），不新增列。

## 关键流程

**入站（一封客户邮件）**

```text
IMAP worker (30s)
  └─ 取新 UID（≤50/轮）→ 解析 MIME → 过滤（自动回复/退信/自发/空邮件）
      └─ inbound::ingest(inbound)
           ├─ 幂等：external_refs / client_msg_id 命中 → 返回
           ├─ threading::resolve(...)：命中 In-Reply-To → 活跃工单 → 新建
           └─ 单事务：contact → case → message(contact) → refs → event
                └─ commit 后 hub.broadcast → 工作台实时刷新 + 未读 +1
```

**归并判定（伪代码）**

```text
if let Some(thread) = refs.lookup_message_thread(in_reply_to_chain) { reuse_or_reopen(thread) }
else if let Some(case) = open_case_for(inbox, contact) {
    if case.last_activity_at > now - window { reuse(case) }
    else { close(case, 'inactive'); create_new() }   // 撞唯一索引 → 重查复用
} else { create_new() }
```

**出站（坐席回复）**

```text
POST /api/support/cases/{id}/messages
  └─ 单事务：INSERT message(user) → UPDATE cases(last_activity_at, first_response_at)
             → INSERT outbox(pending)（connector_id 非空时）
outbox worker (并发 4, 3s 轮询)
  └─ claim（sending, locked_at） → Connector::send(SMTP)
       ├─ ok  → sent + last_outbound_at
       └─ err → failed + attempts+1 + next_attempt_at（退避）；10 次/24h → dead
```

## 依赖与部署

- 新增依赖（全部纯 Rust，rustls，不引 OpenSSL 与外部命令行）：
  `async-imap`（tokio + rustls）、`mail-parser`、`lettre`（tokio1 + rustls）、
  `chacha20poly1305`、`html2text`；
- 桌面随包仍单二进制：`scripts/package-desktop.sh` 无需改动；
- 无公网端口需求（IMAP/SMTP 都是出站）；
- 配置：`ACTFORCE_SECRET_KEY`（可选，32 字节 base64）；否则用数据目录 `secrets.key`。

## Risks / Trade-offs

| 风险 | 缓解 |
|---|---|
| 共用邮箱（`hr@`）被并成一张工单 | 已知限制；窗口 42 天后自然分开；文档写明 |
| 窗口判断依赖 `last_activity_at` 准确 | 所有消息写入路径（入站 + 回复 + 系统备注? 仅入站/坐席回复）统一更新；单测覆盖 |
| 并发建单 | 部分唯一索引 + 撞索引重查复用；单测用并发任务验证 |
| IMAP 服务器差异（UIDVALIDITY 重置、Gmail 归档、Exchange） | 重建游标只信任 `Message-ID` 幂等；重扫上限 200；失败不阻塞整轮 |
| 出站发信被拒（SPF/DKIM/From 不匹配） | `From` 强校验；`last_error` 脱敏展示；文档建议企业邮/中继 |
| 凭据泄露 | AEAD + 密钥与 DB 分离 + API 脱敏 + `last_error` 脱敏 + 日志白名单 |
| 附件撑爆磁盘/内存 | 单封 25MB、单附件 10MB、仅存纯文本正文；超限跳过并记系统备注 |
| SQLite 单写锁下 worker 与请求争用 | 事务短小、批量 ≤50/轮、outbox 并发 4；`PRAGMA busy_timeout` 已有 |
| 邮件循环 | `From == connector 邮箱` 丢弃；`Auto-Submitted`/`Precedence`/`List-Id` 过滤 |

## Migration Plan

1. 0008 迁移（含 down 往返测试）→ `SenderKind::Contact` → 线程归并器 + 单测；
2. connector 框架 + 凭据加密 + connector REST；
3. 入站管道（先用 `MockMailbox` 测试）→ 邮件 IMAP + MIME 解析 + 附件；
4. outbox 状态机（先把 `send_case_message` 事务化）→ SMTP 发送；
5. worker 监督 → 前端最小面 → 端到端烟测（Mock + 真实邮箱各一轮）；
6. 回滚：0008 down 可逆（索引与列），0008 之前的数据不受影响；已生成的 `dead` outbox
   保留但不再消费（关闭 connector 即可）。

## Open Questions

1. 重扫上限 200 封是否够（Gmail 大邮箱首次接入）？要不要提供「只看接入后的新邮件」开关？
2. 出站不需要「引用原文」时是否要省略（当前默认引用最近一条 ≤20 行）？
3. `PATCH /api/support/inboxes/{id}` 是否同时暴露 `auto_reply`（本期固定 `off`）？
