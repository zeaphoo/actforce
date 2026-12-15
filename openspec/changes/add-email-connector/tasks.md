# Tasks

> 范围：`actforce-core` 内落地客服邮箱通道：线程归并（同收件箱同联系人一条活跃工单，
> 静默 42 天后开新单）、`SenderKind::Contact`、connector 框架与凭据加密、入站管道、
> IMAP/MIME/SMTP、outbox worker、connector REST、前端最小面。
> 前置：`add-channel-threads`（线程/能力矩阵）、`add-support-channels` 的 0007 迁移与 support 核心
> （收件箱/工单/坐席/可见性已可用）。
> 不含：FAQ、AI 自动回复/草稿、widget 公网入口（OpenFront 后续）、IM 渠道。

## 1. 数据层与迁移

- [ ] 1.1 新增 `crates/actforce-core/migrations/0008_email_connector.up.sql` / `.down.sql`：`support_inboxes.thread_silence_minutes`（默认 60480）、`support_cases.last_activity_at`、`support_cases.close_reason`、部分唯一索引 `ux_support_cases_open_contact ... WHERE closed_at IS NULL`、`ix_support_cases_contact`；回填 `last_activity_at = updated_at`；不改 `channels` / `threads` / `channel_messages`
- [ ] 1.2 down 迁移：删索引、删列（SQLite 3.35+ `DROP COLUMN` 或重建表），保证 up → down → up 往返成功
- [ ] 1.3 迁移单测：空库与有数据（含多条工单）各跑一次；断言部分唯一索引对「同联系人第二条未关闭工单」报冲突、对已关闭工单不报冲突

## 2. 消息层：`SenderKind::Contact`

- [ ] 2.1 `channels/models.rs` 增 `SenderKind::Contact`（`as_str` / 解析 / 序列化往返）；单测覆盖
- [ ] 2.2 `channels/store.rs`：`create_message` 接受 `Contact`（`sender_id = contact_id`，`sender_name` 快照传入）；补单测证明不写 `user_identities`
- [ ] 2.3 `support/store.rs`：入站消息写入路径（新函数或扩展 `create_message`）与 `threads.last_message_id` / `message_count` / `support_cases.last_activity_at` / `last_inbound_message_id` 更新保持一致
- [ ] 2.4 未读与事件：`contact` 消息计入现有 `channel_reads` 未读（`sender_id != me` 成立）；`channel_events` 带 `thread_id`

## 3. 线程归并

- [ ] 3.1 `support/threading.rs`：`resolve_for_inbound(tx, inbox, contact, in_reply_to_chain, subject, window)` 实现判定顺序：回信命中（`support_external_refs` message → thread）→ 同联系人未关闭工单 → 窗口内复用 / 超窗关闭旧单开新单 → 新建
- [ ] 3.2 状态矩阵：`open`/`pending` 窗口内复用；`resolved` 窗口内**重开**（清 `resolved_at`）；`closed` 新单；`In-Reply-To` 命中则无视窗口与状态重开
- [ ] 3.3 关闭语义：`close_case(reason)` 同时写 `status='closed'`、`closed_at`、`close_reason`（`inactive` 时写一条 `sender_kind='system'` 备注，不入队）
- [ ] 3.4 并发安全：插入撞 `ux_support_cases_open_contact` 时回滚事务、重查未关闭工单并复用（有限重试 2 次）；单测用并发任务验证只建一条单
- [ ] 3.5 `owner_identity_id` 约定：入站新建线程取收件箱 `owner_identity_id`，为空时用 `system` 哨兵；单测覆盖
- [ ] 3.6 `PATCH /api/support/inboxes/{id}` 支持 `thread_silence_minutes`（`0..=525600`，越界 400 `invalid_thread_window`）；`POST /inboxes` 默认 60480；补单测

## 4. 入站管道

- [ ] 4.1 `support/inbound.rs`：`Inbound` 结构（`connector_id` / `external_message_id` / `contact` / `content` / `attachments` / `subject` / `sent_at` / `raw_meta`）与 `ingest()` 入口
- [ ] 4.2 单事务落库：contact upsert → 线程解析（§3）→ 消息（`sender_kind=contact`）→ `support_external_refs`（message / thread）→ `channel_events`；提交后 `hub.broadcast`
- [ ] 4.3 两层幂等：`support_external_refs(connector_id,'message',external_id)` 唯一索引 + `client_msg_id = "email:<Message-ID>"`；重复/并发投递返回既有消息且不重复发事件；补单测
- [ ] 4.4 缺少 `Message-ID` 时用稳定兜底键（发件人 + 主题 + 日期哈希）保证重投幂等；单测
- [ ] 4.5 过滤规则：`Auto-Submitted`、`Precedence: bulk|junk|list`、`List-Id`、`X-Auto-Response-Suppress`、`multipart/report`、`mailer-daemon@`/`postmaster@`、自发（`From == connector 邮箱`）、空邮件、非法地址；单测逐条覆盖
- [ ] 4.6 联系人 upsert：`external_key = "email:" + 小写地址`、`display_name`、`email`、`reply_to` 存 `attributes`、`last_seen_at`；不写 `user_identities`

## 5. Connector 框架与凭据

- [ ] 5.1 `support/connectors/mod.rs`：`Connector` trait（`provider` / `capabilities` / `test` / `poll` / `send`）、`Capabilities`、`TestReport`、`Cursor`、`ConnectorError`
- [ ] 5.2 注册表：`BTreeMap<&'static str, Arc<dyn Connector>>`，编译期注册 `email`；能力校验（`inbound && outbound`，否则 `unidirectional_not_supported`）
- [ ] 5.3 凭据加密：新依赖 `chacha20poly1305`；`secrets` 以 `v1:<base64(nonce||ct)>` 落库，AAD 绑定 `connector_id`；密钥来源 `ACTFORCE_SECRET_KEY` → 数据目录 `secrets.key`（0600）→ 否则 `secret_key_missing`
- [ ] 5.4 脱敏工具：`redact_secrets()` / `redact_error()`；`last_error`、日志、错误响应统一过一遍；单测覆盖密码不出现在任何输出
- [ ] 5.5 `support/connectors/mock.rs`：`MockMailbox` / `MockSender`（内存队列）供入站与 outbox 测试使用

## 6. Connector REST 与权限

- [ ] 6.1 `support/connectors/store.rs`：connector CRUD 查询（列表按 inbox、按 id 读取、加密写 secrets、字段级覆盖更新、健康字段更新）
- [ ] 6.2 路由：`GET/POST /api/support/inboxes/{inbox_id}/connectors`、`GET/PATCH/DELETE /api/support/connectors/{id}`、`POST /connectors/{id}/test`、`POST /connectors/{id}/rotate-secret`；挂进 `support::router()`
- [ ] 6.3 权限与授权：写操作限收件箱 owner/管理员（复用 `require_inbox_manager`）；创建校验 provider 与 `connector.email` feature（未授权 403 `feature_not_entitled`）
- [ ] 6.4 `POST /connectors/{id}/test`：IMAP 登录 + `SELECT INBOX`，SMTP `EHLO` + `AUTH`，不发邮件；返回 `{imap, smtp}` 与脱敏错误；补单测
- [ ] 6.5 响应形状：`secrets` 永久脱敏占位；`config` 完整；健康字段齐全；单测断言
- [ ] 6.6 `entitlement`：`COMMUNITY_FEATURES` 增加 `support.basic`、`connector.email`；补特征测试

## 7. 邮件入站：IMAP + MIME

- [ ] 7.1 新增依赖 `async-imap`（tokio + rustls）、`mail-parser`、`html2text`；确认 `cargo build -p actforce` 与桌面打包不引入 OpenSSL/外部命令行
- [ ] 7.2 `support/connectors/email/config.rs`：`EmailConfig`（imap_host/port/tls、smtp_host/port/tls、username、from_address、poll_interval_secs、mailbox）与 `EmailSecrets`（imap_password、smtp_password）；校验（仅 TLS，否则 `invalid_config`）
- [ ] 7.3 `support/connectors/email/imap.rs`：`ImapMailbox`（TLS、`SELECT INBOX`、`UIDVALIDITY` 比较、`UID FETCH ... BODY.PEEK[]`、单轮 ≤50、游标读写 `config`）
- [ ] 7.4 `UIDVALIDITY` 变化：重建游标（`last_uid=0`）并重扫最近 ≤200 封，只依赖 Message-ID 幂等；超限旧邮件跳过并记一条系统备注
- [ ] 7.5 `support/connectors/email/parse.rs`：MIME 多部分、RFC 2047、`multipart/alternative` 优先 `text/plain`、仅 HTML → 纯文本（保留链接）、`cid` 内联图、附件提取、主题前缀剥离、退信/自动回复头识别；固定语料单测
- [ ] 7.6 附件落盘：`<data_root>/support/files/<inbox>/<connector>/<message>/<filename>`；路径净化；单封 25MB / 单附件 10MB 上限（超限跳过并记系统备注）；写 `channel_messages.attachments`
- [ ] 7.7 附件下载：`GET /api/support/files/{token}`（HMAC-SHA256 签名，TTL 10 分钟，校验工单可见性，无目录穿越）；补单测（过期 403、越权 404）
- [ ] 7.8 健康字段：成功一轮置 `healthy` 并清 `consecutive_failures`；失败置 `error`、记录脱敏 `last_error`、退避重试（30s → 5m）
- [ ] 7.9 单测：MockMailbox 驱动完整入站（新单 / 复用 / 超窗开新单 / `resolved` 重开 / `In-Reply-To` 命中 / 重复投递 / 过滤规则）

## 8. 出站：outbox 与 SMTP

- [ ] 8.1 事务化发件：把 `send_case_message` 的消息写入与 outbox 入队合进同一事务（去掉现有 TODO），并更新 `last_activity_at`
- [ ] 8.2 `support/outbox.rs`：`claim`（`pending`/`failed` 且到 `next_attempt_at`）、`mark_sent`、`mark_failed`（退避序列 `5s→15s→60s→5m→30m→2h→6h`，10 次或 24h → `dead`）、`reclaim_stale`（`sending` 且 `locked_at` > 5 分钟回 `pending`）；单测覆盖每个状态迁移
- [ ] 8.3 单飞约束：依赖 `ux_support_outbox_inflight`，同工单同时只有一条 `sending`；补并发单测
- [ ] 8.4 新增依赖 `lettre`（tokio1 + rustls）；`support/connectors/email/smtp.rs`：TLS/STARTTLS 发送、`From` 校验（`invalid_from_address`）、`Message-ID`、`In-Reply-To`/`References`（查 `last_inbound_message_id` 与外层 refs）、`Subject: Re:`（不堆叠）、`X-ActForce-Case`、`Auto-Submitted`（仅 `auto_reply`）、纯文本 + 可选 HTML、引用最近一条 ≤20 行
- [ ] 8.5 出站 `Message-ID` 回写 `support_external_refs(ref_kind='message')`，使下一封客户回信能命中 `In-Reply-To`
- [ ] 8.6 出站附件：从文件目录读回，超限报 `attachment_too_large` 并提示；单测
- [ ] 8.7 失败可见性：`last_error` 脱敏写入工单系统备注（或状态字段），支持人工重试（重置 `attempts`/`state='pending'`）
- [ ] 8.8 文档：明确不做 DKIM 签名，提示使用企业邮/中继并配置 SPF/DKIM

## 9. 后台任务与监督

- [ ] 9.1 轮询调度器：每个启用 connector 一个任务；每 60s 对账「应有任务集合」（新增/删除/启停/配置变更按 `updated_at` 重启）
- [ ] 9.2 outbox 消费循环：3s 轮询，一次最多 claim 4 条（跨 connector），单条失败不影响其它
- [ ] 9.3 优雅停机：收到信号后停止 claim，等待在途投递 ≤5s；未完成的由 `locked_at` 回收
- [ ] 9.4 清理任务：`support_external_refs` 随工单级联；`dead` outbox 计数（指标/日志）
- [ ] 9.5 在 `channels/mod.rs` 启动（可配置开关，测试环境不启动）；单测验证监督器幂等（重复对账不重复起任务）

## 10. 前端最小面

- [ ] 10.1 `web/src/lib/support.js`：`/api/support/*` 客户端与错误码映射（inbox / case / message / note / connector）
- [ ] 10.2 `web/src/pages/SupportPage.jsx`：收件箱切换、工单列表（状态/指派人/未读筛选）、会话视图（复用 `@actforce/chat-ui` 消息列表）、回复框、状态与指派操作
- [ ] 10.3 `web/src/components/support/ConnectorForm.jsx`：邮件 connector 表单（IMAP/SMTP 配置、凭据输入、测试连接、凭据脱敏显示、启停）
- [ ] 10.4 路由与导航：`App.jsx` 增加 `/support`，`support.basic` 可用时显示入口；i18n 补 `zh` / `en`
- [ ] 10.5 失败可见性：outbox `dead` 时在工单内展示「发送失败 / 重试」；回复发送中状态
- [ ] 10.6 `web/src/components/support/` 最小集合（`CaseList`、`CaseHeader`）；移动端只保证可读可用

## 11. 授权、文档与运维

- [ ] 11.1 `docs/support-channels.md` 增补：邮箱线程归并规则（同联系人 + 42 天窗口 + 状态矩阵）、connector REST、凭据与附件约定
- [ ] 11.2 `docs/email-connector.md`（新）：IMAP/SMTP 配置示例（Gmail / 企业微信邮 / 自建）、发信信誉（SPF/DKIM）、常见故障（UIDVALIDITY、认证失败、发信被拒）
- [ ] 11.3 结构化日志与脱敏：`inbox_id`/`connector_id`/`case_id`/外层消息 id；不记录正文与凭据
- [ ] 11.4 `add-support-channels` 的 4.x / 7.x 任务标注「由 `add-email-connector` 承接」

## 12. 测试与验收

- [ ] 12.1 `cargo test -p actforce-core --lib` 通过；`cargo clippy -p actforce-core` 无新增告警
- [ ] 12.2 迁移：空库 / 有数据 up → down → up；断言 `channels`/`threads`/`channel_messages` 行数与结构不受影响
- [ ] 12.3 归并规则矩阵测试：窗口内复用、超窗开新单并关旧单、`resolved` 重开、`closed` 新单、`In-Reply-To` 命中无视窗口、不同收件箱独立、并发只建一条
- [ ] 12.4 入站幂等：同一 Message-ID 重复与并发；缺 Message-ID 的兜底键
- [ ] 12.5 outbox：claim / sent / failed 退避 / dead / `locked_at` 回收 / 同工单串行 / 事务内入队
- [ ] 12.6 凭据：密文落库、API 脱敏、字段级更新、`last_error` 脱敏、密钥缺失报错
- [ ] 12.7 附件：落盘、大小上限、签名 URL 过期与越权
- [ ] 12.8 端到端烟测：MockMailbox 入站 → 建单 → 坐席回复 → MockSender 投递成功；同一联系人第二轮进同一工单；把窗口调小后第三轮开新单
- [ ] 12.9 真实邮箱烟测：真实 IMAP/SMTP 收发各一次，三轮往返，附件双向（可手工执行，记录结果）
- [ ] 12.10 运行 `openspec validate add-email-connector --strict`

## 13. 后续独立变更（不阻塞本变更）

- [ ] 13.1 `add-support-faq`：FAQ 检索、`auto_reply` 策略矩阵、agent 应答与草稿（设计见 `add-support-channels` §9/§10）
- [ ] 13.2 `add-openfront-service`：widget 与 webhook 公网入口（已立项，后续实现）
- [ ] 13.3 `add-im-connectors`：飞书 / 企业微信 / 平台电商 IM
- [ ] 13.4 邮箱增强：按主题拆分开关、共用邮箱识别、IMAP IDLE、DKIM 签名、退信自动处置、发信配额
- [ ] 13.5 工单增强：SLA、排班、CSAT、批量操作、看板
