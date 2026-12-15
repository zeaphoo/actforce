# Spec Delta

## Purpose

定义客服邮箱通道的端到端行为：线程归并（同收件箱同联系人一条活跃工单，静默 42 天后开新单）、
入站幂等与过滤、IMAP 轮询与游标、MIME 解析与附件、出站 outbox 与 SMTP 发信、
凭据加密与脱敏、connector 管理与健康。所有工作区侧接口在 `actforce-core` 内实现，
邮件通道为出站连接，不依赖公网入口。

## ADDED Requirements

### Requirement: 外联人身份与发送者类型

系统 SHALL 支持 `sender_kind = 'contact'` 的消息发送者，用于外部联系人（无工作区身份）。
`store::create_message` MUST 接受该类型并写入 `sender_id = support_contacts.id`、
`sender_name = 联系人显示名快照`。入站消息 MUST NOT 在 `user_identities` 中创建任何行。
联系人以 `external_key = "email:" + 小写地址` 在收件箱内唯一。

#### Scenario: 外部联系人发消息

- **WHEN** 一封来自 `Zhang@Example.com` 的邮件通过入站管道落库
- **THEN** 消息 `sender_kind = contact`，`sender_id` 指向 `support_contacts.id`，
  该联系人的 `external_key = "email:zhang@example.com"`，`user_identities` 行数不变

#### Scenario: 联系人不进入身份表

- **WHEN** 同一地址在同一个收件箱发来第二封邮件
- **THEN** 复用同一个 contact 行，不新增 `user_identities` 行，`last_seen_at` 更新

### Requirement: 线程归并：同收件箱同联系人一条活跃工单

系统 SHALL 按 `(inbox_channel_id, contact_id)` 归并工单：同一个联系人在同一收件箱内
MUST 至多存在一条未关闭（`closed_at IS NULL`）工单，该不变式 MUST 由数据库部分唯一索引保证。
同一联系人在不同收件箱 MUST 各自独立建单。

#### Scenario: 窗口内第二封邮件复用同一工单

- **WHEN** 联系人有未关闭工单且 `last_activity_at` 距今不超过静默窗口，再发来一封新邮件
- **THEN** 该邮件 MUST 落到同一工单，不新建工单，`last_activity_at` 更新

#### Scenario: 超出窗口开新单

- **WHEN** 联系人的未关闭工单 `last_activity_at` 距今超过静默窗口，再发来新邮件
- **THEN** 旧工单 MUST 置为 `closed`（`closed_at` 与 `close_reason = 'inactive'`）并写入一条系统备注，
  同时新建工单作为新线程，`subject` 取本封主题

#### Scenario: resolved 工单在窗口内收到来信

- **WHEN** 工单状态为 `resolved`（未关闭）且在窗口内收到新邮件
- **THEN** 该工单 MUST 重开为 `open`（清 `resolved_at`），邮件落到该工单

#### Scenario: closed 工单后来信

- **WHEN** 工单已 `closed`（人工或超时关闭），收到来自该联系人的普通新邮件（未命中旧 Message-ID）
- **THEN** MUST 新建工单，不复用旧工单

#### Scenario: 不同收件箱不合并

- **WHEN** 同一邮箱分别向两个收件箱发信
- **THEN** 两个收件箱各自创建联系人与工单，互不影响

#### Scenario: 并发来信只建一条活跃工单

- **WHEN** 两个 worker 同时处理同一联系人的两封新邮件且当时没有活跃工单
- **THEN** 只创建一条活跃工单（唯一索引兜底，失败方回滚后重查复用），两条消息都属于该工单

### Requirement: 静默窗口配置

`support_inboxes.thread_silence_minutes` MUST 存在，默认值 MUST 为 `60480`（42 天）。
`0` MUST 表示永不复用（每封新邮件新建工单）。该值 MUST 可通过
`PATCH /api/support/inboxes/{id}` 修改，允许范围 `0..=525600`，越界 MUST 返回 400
`invalid_thread_window`。

#### Scenario: 默认 42 天

- **WHEN** 新建收件箱
- **THEN** `thread_silence_minutes = 60480`

#### Scenario: 设为 0

- **WHEN** 管理员把某收件箱 `thread_silence_minutes` 设为 0，随后同一联系人连发两封邮件
- **THEN** 两封邮件各自建成两张工单

#### Scenario: 非法取值

- **WHEN** 提交 `thread_silence_minutes = -1` 或 `= 600000`
- **THEN** 返回 400 `invalid_thread_window`，配置不变

### Requirement: 回信命中优先于窗口

入站邮件含 `In-Reply-To` 或 `References` 时，系统 MUST 先在
`support_external_refs(ref_kind='message')` 中查找对应消息；命中 MUST 把邮件归入该消息所属工单，
并 MUST 重开该工单（若已 `resolved` 或 `closed`），不受静默窗口限制。
未命中时 MUST 回退到联系人活跃工单规则。

#### Scenario: 直接回复旧邮件

- **WHEN** 客户回复一封 90 天前工单里的邮件（`In-Reply-To` 指向该工单已知 Message-ID）
- **THEN** 该回复 MUST 归入原工单并把它重开为 `open`，即使超过 42 天窗口

#### Scenario: References 链命中

- **WHEN** 邮件 `In-Reply-To` 缺失但 `References` 中含某已知 Message-ID
- **THEN** 按该命中消息归入对应工单

### Requirement: 入站幂等

同一封外部邮件 MUST 只落库一次。系统 MUST 同时使用两层幂等：
`support_external_refs(connector_id, ref_kind='message', external_id=Message-ID)` 唯一索引，
与 `channel_messages.client_msg_id = "email:" + Message-ID` 的消息级唯一索引。
任一层命中 MUST 直接返回既有消息，不新建、不更新活动时间、不重复推送事件。

#### Scenario: 重复投递

- **WHEN** 同一个 Message-ID 被处理两次（含并发）
- **THEN** 只有一条消息、一个事件；第二次返回既有消息

#### Scenario: 缺少 Message-ID

- **WHEN** 邮件没有 `Message-ID` 头
- **THEN** 系统用稳定的兜底键（由发件人、主题、日期等派生）保证重投仍幂等

### Requirement: 邮件过滤

系统 MUST 丢弃或不建单以下邮件，且 MUST NOT 对其自动回复：
自动回复（`Auto-Submitted`）、群发（`Precedence: bulk|junk|list`）、邮件列表（`List-Id`）、
退信（`multipart/report` 或 `mailer-daemon@`/`postmaster@`）、
自发（`From` 等于 connector 自身地址）、空正文且无附件、发件人地址非法。

#### Scenario: 自动回复不建单

- **WHEN** 收到带 `Auto-Submitted: auto-replied` 的邮件
- **THEN** 不创建工单、不写入工单消息

#### Scenario: 自发邮件

- **WHEN** 收到 `From` 等于 connector 自己邮箱地址的邮件
- **THEN** 丢弃，不建单（防循环）

### Requirement: IMAP 轮询与游标

邮箱 connector MUST 通过 IMAP 轮询收信（默认 30s/轮，可配，最小 10s），
MUST 仅使用 TLS（隐式 TLS 或 STARTTLS），MUST 使用 `BODY.PEEK[]` 不改动邮件已读状态。
游标（`uid_validity`、`last_uid`）MUST 持久化在 `support_connectors.config`。
单轮处理 MUST 有上限（50 封）。`UIDVALIDITY` 变化时 MUST 重建游标并只依赖
`Message-ID` 幂等重扫（上限 200 封）。

#### Scenario: 增量收信

- **WHEN** 邮箱有新邮件
- **THEN** 只拉取 `last_uid` 之后的新邮件，处理后游标前移

#### Scenario: UIDVALIDITY 变化

- **WHEN** 服务器重置 UIDVALIDITY
- **THEN** 游标重建，重扫上限内邮件；已处理过的按 Message-ID 幂等跳过

#### Scenario: 单封解析失败

- **WHEN** 某封邮件解析抛错
- **THEN** 记录 `last_error` 与 `consecutive_failures`，继续处理同轮其余邮件

#### Scenario: 明文 IMAP

- **WHEN** connector 配置端口为非 TLS 且未启用 STARTTLS
- **THEN** 连接被拒绝并返回 `invalid_config`

### Requirement: MIME 解析

系统 MUST 解析多部分 MIME、RFC 2047 编码字；`multipart/alternative` MUST 优先 `text/plain`；
仅 HTML 时 MUST 转为纯文本并保留链接 URL。系统 MUST NOT 把原始 HTML 作为消息正文落库。
`cid` 内联图片与附件 MUST 在 `channel_messages.attachments` 中体现。
新工单 `subject` MUST 使用去前缀（`Re:`/`Fwd:`/`回复:`/`答复:`/`转发:`）后的主题，空则 `（无主题）`。

#### Scenario: 纯文本优先

- **WHEN** 邮件同时有 `text/plain` 与 `text/html`
- **THEN** 存纯文本内容

#### Scenario: 只有 HTML

- **WHEN** 邮件只有 `text/html`
- **THEN** 内容为转换后的纯文本，链接 URL 保留，消息中不含原始 HTML 标签

#### Scenario: 主题前缀

- **WHEN** 邮件主题为 `Re: 回复: 订单问题`
- **THEN** 新工单 `subject = "订单问题"`

### Requirement: 附件

入站附件 MUST 落盘并按 inbox/connector 隔离；单封合计 MUST 不超过 25MB、单附件 MUST
不超过 10MB，超限 MUST 记系统备注并跳过该附件（不丢整封邮件）。附件下载 MUST 使用
HMAC 签名 URL（TTL 10 分钟），且 MUST 校验请求者可见该工单。
文件名 MUST 净化，禁止目录穿越。

#### Scenario: 正常附件

- **WHEN** 邮件带一个 1MB PDF
- **THEN** 落盘，消息 `attachments` 含文件名、大小、MIME 与签名下载 URL

#### Scenario: 超大附件

- **WHEN** 邮件带一个 15MB 附件
- **THEN** 该附件被跳过，工单中写入一条系统备注说明超限，正文仍落库

#### Scenario: 签名过期

- **WHEN** 使用过期签名访问附件
- **THEN** 返回 403，不泄露文件是否存在

### Requirement: 出站 outbox 状态机

坐席对绑定了 connector 的工单发送回复时，系统 MUST 在**同一事务**里写入消息与
`support_outbox(pending)`。worker MUST 按状态机消费：`pending → sending → sent | failed → dead`；
同一工单 MUST 单飞（同时只有一个 `sending`）；失败 MUST 按
`5s → 15s → 60s → 5m → 30m → 2h → 6h` 退避；达到 10 次或累计 24h MUST 进 `dead`；
`sending` 超过 5 分钟 MUST 视为锁过期回收为 `pending`。内部备注 MUST NOT 入队。

#### Scenario: 事务内入队

- **WHEN** 坐席发送回复到绑定邮件 connector 的工单
- **THEN** 消息与 outbox 行一起提交；若入队失败，消息也不落库

#### Scenario: 发送成功后不再重试

- **WHEN** SMTP 投递成功
- **THEN** outbox 置 `sent`、写 `sent_at`、更新 connector `last_outbound_at`

#### Scenario: 重试与死信

- **WHEN** SMTP 连续失败
- **THEN** `attempts` 递增、`next_attempt_at` 按退避后移；达上限后置 `dead`，
  工单内显示发送失败状态且可人工重试

#### Scenario: 锁超时回收

- **WHEN** outbox 行处于 `sending` 且 `locked_at` 超过 5 分钟
- **THEN** 回收为 `pending`，可被重新 claim

#### Scenario: 同工单串行

- **WHEN** 同一工单有两条待发回复
- **THEN** 同一时刻只有一条处于 `sending`，按创建顺序投递

### Requirement: SMTP 发信

发信 MUST 使用 SMTP（TLS/STARTTLS，rustls），`From` MUST 是 connector 配置的已验证发件地址，
否则 MUST 失败并返回 `invalid_from_address`。邮件 MUST 设置 `Message-ID`、
`In-Reply-To` / `References`（取该工单最近一条入站消息）、`Subject: Re: {subject}`
（不重复堆叠 `Re:`）、`X-ActForce-Case: {thread_id}`；自动回复 MUST 带
`Auto-Submitted: auto-replied`。系统 MUST NOT 做 DKIM 签名，文档 MUST 提示用户自行配置 SPF/DKIM。

#### Scenario: 回复落到客户的线程里

- **WHEN** 坐席在工单里回复并投递成功
- **THEN** 邮件含 `In-Reply-To` 指向客户最近一封邮件的 `Message-ID`，`X-ActForce-Case` 为工单 id

#### Scenario: From 不匹配

- **WHEN** connector 的 `from_address` 与 SMTP 账号不一致且未声明为已验证别名
- **THEN** 发送失败并返回 `invalid_from_address`，outbox 记失败原因（脱敏）

### Requirement: 凭据加密与脱敏

`support_connectors.secrets` MUST 以 AEAD（chacha20poly1305）加密落库，AAD MUST 绑定
`connector_id`；密钥来源 MUST 为 `ACTFORCE_SECRET_KEY` 或数据目录 `secrets.key`（0600，
首次生成）。密钥不可用时创建 connector MUST 返回 500 `secret_key_missing`。
API 返回的 `secrets` MUST 永久脱敏（只显示是否已配置）；更新 MUST 支持按字段覆盖。
`last_error`、日志与错误响应 MUST NOT 出现密码或口令。

#### Scenario: 密钥不可读

- **WHEN** 检查数据库中的 `secrets` 字段
- **THEN** 值为 `v1:` 前缀的密文，不含明文密码

#### Scenario: 脱敏回显

- **WHEN** 请求 `GET /api/support/connectors/{id}`
- **THEN** `secrets` 字段显示占位（如 `"***"`），`config` 完整返回

#### Scenario: 字段级更新

- **WHEN** 只提交 `config` 不改密码
- **THEN** 既有密码保持原值

#### Scenario: 错误信息脱敏

- **WHEN** SMTP 认证失败
- **THEN** `last_error` 与响应中不含密码明文

### Requirement: Connector 管理与权限

系统 SHALL 提供 connector 的 CRUD 与测试接口：
`GET/POST /api/support/inboxes/{inbox_id}/connectors`、
`GET/PATCH/DELETE /api/support/connectors/{id}`、
`POST /api/support/connectors/{id}/test`、`POST /api/support/connectors/{id}/rotate-secret`。
写操作 MUST 限于收件箱 owner 或管理员；创建 MUST 校验 provider 已注册、
能力为双向（`inbound && outbound`）且 feature `connector.email` 已授权。
未授权 MUST 返回 403 `feature_not_entitled`；单向 provider MUST 返回 400
`unidirectional_not_supported`。`test` MUST 只做连接/认证校验（IMAP 登录、
SMTP EHLO/AUTH），MUST NOT 发送邮件。

#### Scenario: 创建邮件连接器

- **WHEN** 收件箱 owner 提交 `provider = "email"` 与 IMAP/SMTP 配置
- **THEN** 创建成功，响应包含 `id` 与脱敏后的 `secrets`，状态为 `pending`

#### Scenario: 非 owner 写操作

- **WHEN** 非 owner 且非管理员尝试创建或修改 connector
- **THEN** 返回 403（或 404，若不可见该收件箱）

#### Scenario: 单向 provider

- **WHEN** 注册或创建仅支持入站的 provider
- **THEN** 返回 400 `unidirectional_not_supported`

#### Scenario: 测试连接

- **WHEN** 调用 `POST /api/support/connectors/{id}/test` 且凭据正确
- **THEN** 返回 `{imap:{ok:true}, smtp:{ok:true}}`，不发送任何邮件

### Requirement: 健康与可观测

connector MUST 维护 `status`（`pending|healthy|error|disabled`）、`last_inbound_at`、
`last_outbound_at`、`last_error`、`consecutive_failures`；成功一轮 MUST 复位失败计数并置
`healthy`；连续失败 MUST 置 `error` 并退避重试。日志 MUST 记录
`inbox_id`/`connector_id`/`case_id`/外层消息 id，MUST NOT 记录消息正文与凭据。

#### Scenario: 轮询恢复

- **WHEN** 连接器经历若干次失败后成功收信
- **THEN** `status` 变回 `healthy`，`consecutive_failures = 0`，`last_inbound_at` 更新

#### Scenario: 日志脱敏

- **WHEN** 处理一封带正文与凭据的邮件
- **THEN** 日志中只有标识与状态，没有正文与密码

### Requirement: 错误响应

客服与连接器接口的 4xx/5xx MUST 返回 `{"code":"...","message":"..."}`，并使用语义化 code
（如 `connector_not_found`、`invalid_provider`、`unidirectional_not_supported`、
`invalid_config`、`connector_test_failed`、`secret_key_missing`、`feature_not_entitled`、
`invalid_thread_window`、`invalid_from_address`、`attachment_too_large`、
`mailbox_auth_failed`、`smtp_auth_failed`、`payload_too_large`、`not_found`）。
响应 MUST NOT 包含 SQL、路径、堆栈或凭据。

#### Scenario: 未知 connector

- **WHEN** 请求不存在的 connector id
- **THEN** 返回 404 `connector_not_found`
