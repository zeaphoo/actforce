# Tasks

> 范围：`actforce-core` 内落地客服邮箱通道：线程归并（同收件箱同联系人一条打开工单，
> 静默 42 天后开新单）、`SenderKind::Contact`、connector 框架与凭据加密、入站管道、
> IMAP/MIME/SMTP、outbox worker、connector REST、前端最小面。
> 前置：`0007_support` 已落地（`connectors` / `external_contacts` / `support_cases` /
> `outbox` / `channel_messages.external_id` / `channels.settings` 的 `SupportSettings`）。
> 不含：AI 应答策略、FAQ、人工坐席/权限名单、widget 公开入口（OpenFront 后续）、IM 渠道。

## 1. 迁移

- [x] 1.1 `outbox.locked_at DATETIME` 已直接加入 `0007_support.up.sql`（`state='sending'` 的租约时间，用于锁超时回收）

## 2. 消息层：`SenderKind::Contact` 与 `external_id`

- [x] 2.1 `channels/models.rs` 增 `SenderKind::Contact`（`as_str` / 解析 / 序列化往返）；单测覆盖
- [x] 2.2 `channels/store.rs`：`create_message` 接受 `Contact`，支持写入 `external_id`（`NewMessage` 增可选字段）；补单测证明不写 `user_identities`、`external_id` 唯一索引冲突可识别
- [x] 2.3 未读与事件：`contact` 消息计入现有 `channel_reads` 未读；`channel_events` 带 `thread_id`

## 3. 线程归并

- [x] 3.1 `support/threading.rs`：`resolve_for_inbound(tx, channel_id, contact_id, in_reply_to_chain, subject, window)` 实现判定顺序：回信命中（`channel_messages.external_id` → 所属 thread）→ 同联系人打开工单 → 窗口内复用 / 超窗关闭旧单开新单 → 新建
- [x] 3.2 状态矩阵：打开工单窗口内复用；已关闭工单新建；`In-Reply-To` 命中则无视窗口与开关状态重开（清 `closed_at` / `close_reason`）
- [x] 3.3 关闭语义：`close_case(reason)` 同时写 `closed_at` 与 `close_reason`（`inactive` / `manual`）
- [x] 3.4 并发安全：插入撞 `ux_support_cases_open_contact` 时回滚事务、重查打开工单并复用（有限重试 2 次）；并发单测验证只建一条
- [x] 3.5 入站线程 `owner_identity_id`：取收件箱频道的 `owner_identity_id`，为空用 `system` 哨兵；单测覆盖

## 4. 入站管道

- [x] 4.1 `support/inbound.rs`：`Inbound` 结构（`connector_id` / `external_message_id` / `contact{external_key, display_name, email, reply_to}` / `content` / `attachments` / `subject` / `sent_at` / `raw_meta`）与 `ingest()` 入口
- [x] 4.2 单事务落库：contact upsert → 线程解析（§3）→ 消息（`sender_kind=contact`, `external_id`）→ `threads` 计数 → `support_cases.last_activity_at` → `channel_events`；提交后 `hub.broadcast`
- [x] 4.3 幂等：`channel_messages.external_id` 唯一索引命中即返回既有消息，不新建、不动 `last_activity_at`、不重复发事件；重复与并发单测
- [ ] 4.4 缺少 `Message-ID` 时用稳定兜底键（发件人 + 日期 + 主题哈希）写 `external_id`；由邮件解析层（7.5）生成兜底键后再覆盖单测
- [x] 4.5 过滤规则：`Auto-Submitted`、`Precedence: bulk|junk|list`、`List-Id`、`X-Auto-Response-Suppress`、`multipart/report`、`mailer-daemon@`/`postmaster@`、自发（`From == connector 邮箱`）、空邮件、非法地址；逐条单测
- [x] 4.6 联系人 upsert：`external_key = "email:" + 小写地址`、`display_name`、`email`、`reply_to`、`last_seen_at`；不写 `user_identities`

## 5. Connector 框架与凭据

- [x] 5.1 `support/connectors/mod.rs`：`Connector` trait（`provider` / `capabilities` / `test` / `poll` / `send`）、`Capabilities`、`TestReport`、`Cursor`、`ConnectorError`
- [x] 5.2 注册表：`BTreeMap<&'static str, Arc<dyn Connector>>`，编译期注册 `email`
- [x] 5.3 凭据加密：新依赖 `chacha20poly1305`；`secrets` 以 `v1:<base64(nonce||ct)>` 落库，AAD 绑定 `connector_id`；密钥来源 `ACTFORCE_SECRET_KEY` → 数据目录 `secrets.key`（0600）→ 否则 `secret_key_missing`
- [x] 5.4 脱敏工具：`redact_secrets()` / `redact_error()`；`last_error`、日志、错误响应统一过；单测覆盖密码不出现在任何输出
- [x] 5.5 `support/connectors/mock.rs`：`MockMailbox` / `MockSender`（内存队列）供入站与 outbox 测试使用

## 6. Connector REST 与权限

- [x] 6.1 `support/connectors/store.rs`：connector CRUD 查询（按 inbox 列表、按 id 读取、加密写 secrets、字段级覆盖更新、健康字段更新、`account_key` 冲突检测）
- [x] 6.2 路由：`GET/POST /api/support/inboxes/{inbox_id}/connectors`、`GET/PATCH/DELETE /api/support/connectors/{id}`、`POST /connectors/{id}/test`、`POST /connectors/{id}/rotate-secret`；挂进 `support::router()`
- [x] 6.3 权限：写操作限收件箱 owner 或管理员（复用 `require_inbox_manager`）；读要求收件箱可见；`account_key` 冲突返回 409 `mailbox_already_bound`
- [ ] 6.4 `POST /connectors/{id}/test`：IMAP 登录 + `SELECT INBOX`，SMTP `EHLO` + `AUTH`，不发邮件；返回 `{imap, smtp}` 与脱敏错误（当前为 TCP 可达性探测，真实握手随 §7 落地）
- [x] 6.5 响应形状：`secrets` 永久脱敏占位；`config` 完整；健康字段齐全；单测断言

## 7. 邮件入站：IMAP + MIME

- [x] 7.1 新增依赖 `async-imap`（tokio + rustls）、`mail-parser`、`html2text`；确认 `cargo build -p actforce` 与桌面打包不引入 OpenSSL/外部命令行
- [x] 7.2 `support/connectors/email/config.rs`：`EmailConfig`（imap_host/port/tls、smtp_host/port/tls、username、from_address、poll_interval_secs、mailbox、uid_validity、last_uid）与 `EmailSecrets`（imap_password、smtp_password）；校验（仅 TLS，否则 `invalid_config`）
- [x] 7.3 `support/connectors/email/imap.rs`：`ImapMailbox`（TLS、`SELECT INBOX`、`UIDVALIDITY` 比较、`UID FETCH ... BODY.PEEK[]`、单轮 ≤50、游标读写 `config`）
- [x] 7.4 `UIDVALIDITY` 变化：重建游标（`last_uid=0`）并重扫最近 ≤200 封，只依赖 `external_id` 幂等；超限旧邮件跳过并记一条系统备注
- [x] 7.5 `support/connectors/email/parse.rs`：MIME 多部分、RFC 2047、`multipart/alternative` 优先 `text/plain`、仅 HTML → 纯文本（保留链接）、`cid` 内联图、附件提取、主题前缀剥离、退信/自动回复头识别；固定语料单测
- [x] 7.6 附件落盘：`<data_root>/support/files/<channel>/<connector>/<message>/<filename>`；路径净化；单封 25MB / 单附件 10MB 上限（超限跳过并记系统备注）；写 `channel_messages.attachments`
- [x] 7.7 附件下载：`GET /api/support/files/{token}`（HMAC-SHA256 签名，TTL 10 分钟，校验工单可见性，无目录穿越）；单测（过期 403、越权 404）
- [x] 7.8 健康字段：成功一轮置 `healthy` 并清 `consecutive_failures`；失败置 `error`、记录脱敏 `last_error`、退避重试（30s → 5m）
- [x] 7.9 单测：MockMailbox 驱动完整入站（新单 / 复用 / 超窗开新单 / `In-Reply-To` 命中重开 / 重复投递 / 过滤规则）

## 8. 出站：outbox 与 SMTP

- [x] 8.1 事务化发件：把写消息、更新 `support_cases.last_activity_at`、入队 `outbox` 合进同一事务（AI agent 与人的回复同等对待；`sender_kind='system'` 不入队）
- [x] 8.2 `support/outbox.rs`：`claim`（`pending`/`failed` 且到 `next_attempt_at`，写 `state='sending'` + `locked_at=now`）、`mark_sent`、`mark_failed`（退避 `5s→15s→60s→5m→30m→2h→6h`，10 次或 24h → `dead`）、`reclaim_stale`（`sending` 且 `locked_at < now-5m` → `pending`）；单测覆盖每个状态迁移
- [x] 8.3 单飞约束：同一工单同时只有一条 `sending`（按 thread 取最老 pending / 事务内标记）；并发单测
- [x] 8.4 新增依赖 `lettre`（tokio1 + rustls）；`support/connectors/email/smtp.rs`：TLS/STARTTLS、`From` 校验（`invalid_from_address`）、`Message-ID: <{message_id}@{from_domain}>` 并写回 `channel_messages.external_id`、`In-Reply-To`/`References`（最近一条入站消息的 `external_id`）、`Subject: Re:`（不堆叠）、`X-ActForce-Case`、`Auto-Submitted`（自动回复时）、纯文本 + 可选 HTML、引用最近一条 ≤20 行
- [ ] 8.5 出站附件：从文件目录读回，超限报 `attachment_too_large` 并提示；单测（当前显式返回“未实现”，不做静默丢弃）
- [ ] 8.6 失败可见性：`last_error` 脱敏写入 `outbox.last_error` / 工单系统备注，支持人工重试（重置 `attempts`/`state='pending'`）
- [ ] 8.7 文档：明确不做 DKIM 签名，提示使用企业邮/中继并配置 SPF/DKIM

## 9. 后台任务与监督

- [x] 9.1 轮询调度器：每个启用 connector 一个任务；每 60s 对账「应有任务集合」（新增/删除/启停/配置变更按 `updated_at` 重启）
- [x] 9.2 outbox 消费循环：3s 轮询，一次最多 claim 4 条（跨 connector），单条失败不影响其它
- [ ] 9.3 优雅停机：收到信号后停止 claim，等待在途投递 ≤5s；未完成的由锁超时回收
- [ ] 9.4 清理任务：`external_contacts` / `support_cases` 随频道级联；`outbox` 随消息级联；`dead` 计数（指标/日志）
- [x] 9.5 在 `channels/mod.rs` 启动（可配置开关，测试环境不启动）；监督器幂等单测（重复对账不重复起任务）

## 10. 前端：在现有聊天页里接入 support（不新增页面/路由）

> 收件箱就是 `kind='support'` 的频道，已经在聊天页的「频道」里（`presentation: thread_list`
> 已渲染为卡片列表）。这一节是把现有聊天页对接到 `/api/support/*`，不新建 `/support` 页。

- [x] 10.1 `web/src/lib/support.js`：`/api/support/*` 客户端与错误码映射（inbox / case / message / note / connector）
- [x] 10.2 频道列表项：`kind='support'` 的频道带「客服」标识；`ChatSidebar` 的新建下拉增加「客服收件箱」（调 `POST /api/support/inboxes`）
- [x] 10.3 `ChannelView` 的 `thread_list`：工单列表改为读 `GET /api/support/inboxes/{id}/cases`（显示联系人、open/closed、`last_activity_at`），「新建」按钮改为 `POST /api/support/inboxes/{id}/cases`
- [x] 10.4 工单面板：消息读写走 `/api/support/cases/{id}/messages`（含 `/notes` 内部备注），关闭/重开走 `PATCH /api/support/cases/{id}`；隐藏 support 不适用的线程锁/归档等控件
- [x] 10.5 客服设置面板（从 support 频道头部进入，限 owner/admin）：收件箱设置（`greeting` / `offline_message` / `auto_reply` / `thread_silence_minutes`）+ 邮件 Connector 表单（IMAP/SMTP、凭据输入、测试连接、凭据脱敏、启停）
- [ ] 10.6 失败可见性：outbox `dead` 时工单内显示「发送失败 / 重试」；i18n 补 `zh` / `en`

## 11. 授权、文档与运维

- [ ] 11.1 `docs/support-channels.md`：补充 connector REST、凭据与附件约定（线程规则已在）
- [x] 11.2 `docs/email-connector.md`（新）：IMAP/SMTP 配置示例（Gmail / 企业微信邮 / 自建）、发信信誉（SPF/DKIM）、常见故障（UIDVALIDITY、认证失败、发信被拒）
- [x] 11.3 结构化日志与脱敏：`channel_id`/`connector_id`/`thread_id`/外部消息 id；不记录正文与凭据

## 12. 测试与验收

- [ ] 12.1 `cargo test -p actforce-core --lib` 通过；`cargo clippy -p actforce-core` 无新增告警
- [ ] 12.2 归并规则矩阵测试：窗口内复用、超窗开新单并关旧单、已关闭工单新单、`In-Reply-To` 命中重开、不同收件箱独立、并发只建一条
- [ ] 12.3 入站幂等：同一 `external_id` 重复与并发；缺 `Message-ID` 的兜底键
- [ ] 12.4 outbox：claim / sent / failed 退避 / dead / 锁超时回收 / 同工单串行 / 事务内入队
- [ ] 12.5 凭据：密文落库、API 脱敏、字段级更新、`last_error` 脱敏、密钥缺失报错
- [ ] 12.6 附件：落盘、大小上限、签名 URL 过期与越权
- [ ] 12.7 端到端烟测：MockMailbox 入站 → 建单 → 回复 → MockSender 投递成功；同一联系人第二轮进同一工单；把窗口调小后第三轮开新单
- [ ] 12.8 真实邮箱烟测：真实 IMAP/SMTP 收发各一次，三轮往返，附件双向（可手工执行，记录结果）
- [ ] 12.9 运行 `openspec validate add-email-connector --strict`

## 13. 后续独立变更（不阻塞本变更）

- [ ] 13.1 `add-support-faq`：FAQ 检索、AI 应答策略、草稿
- [ ] 13.2 `add-openfront-service`：widget 与 webhook 公网入口（已立项，后续实现）
- [ ] 13.3 `add-im-connectors`：飞书 / 企业微信 / 平台电商 IM
- [ ] 13.4 邮箱增强：按主题拆分开关、共用邮箱识别、IMAP IDLE、DKIM 签名、退信自动处置、发信配额
- [ ] 13.5 工单增强：SLA、坐席/指派、CSAT、批量操作、看板
