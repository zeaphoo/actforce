# Tasks

> **口径已修订**：1.x/2.x 中部分已实现内容已按最终 schema 重做；
> 以 `docs/support-channels.md` 与 `0007_support` 为准。

> 范围：`support` 收件箱（频道）+ 工单（线程）+ 邮件与 Web Widget 两个双向连接器。
> 前置：`add-channel-threads`（线程、能力矩阵、`channel_messages.thread_id`）。
> 飞书与企业微信只做设计（§11 列出后续变更），本清单不包含其实现。

## 1. 数据层与迁移

- [x] 1.1 新增 `crates/actforce-core/migrations/0007_support.up.sql` / `.down.sql`：`support_inboxes`、`support_agents`、`support_connectors`、`support_contacts`、`support_cases`（`thread_id` 主键）、`support_external_refs`、`support_outbox`、`support_faq`、`support_faq_fts`、`support_widget_sessions`（DDL 见 design.md §「数据模型」）；不改 `channels` / `channel_messages` 结构；在空库与有工单的库上各跑一次 up → down → up
- [x] 1.2 迁移单测：`support_*` 建表与索引存在；`threads` / `channel_messages` / `channel_events` 行数与结构未受影响；down 只删 `support_*`
- [x] 1.3 扩展 `ChannelKind`：只加 `Support`；按 `channel-kinds` 的能力矩阵实现 `threads_only` / `posts` / `thread_list`；补齐 round-trip 与能力单测
- [ ] 1.4 扩展 `SenderKind`：`Contact`（CHECK 已由 0005 去掉，无需重建）；`sender_kind` 的写入与解析；`ChannelMessage` 序列化单测覆盖 `contact`
- [x] 1.5 新增 `support/store.rs`：inbox / case / contact / agents / FAQ / external_refs 的 CRUD 与查询，全部接收 `&DbPool`；case 读写以 `thread_id` 为键；单测覆盖唯一键冲突、级联删除、分页排序
- [ ] 1.6 `channels.store::create_message` 支持 `sender_kind = contact` 且不解析身份；`sender_name` 由调用方快照传入；补单测证明外部消息不创建 `user_identities` 行

## 2. 权限、可见性与路由

- [x] 2.1 新增 `support/visibility.rs`：`SupportVisible`（实现 `ChannelVisibility`，只放行坐席与管理员可见的 `support` 收件箱）与 `SupportThreadVisibility`（实现 `ThreadVisibility`，inbox 坐席 + assignee + 管理员）；两者在 `app.rs` 注入
- [x] 2.2 单测：普通成员列表不含客服频道；坐席可见；移除坐席后 `GET /sync` 不再返回其事件；被指派人只可见自己工单；可见性集合大小不随工单数增长
- [x] 2.3 `POST /api/support/inboxes` 等接口复用 `resolve_identity`，写操作限定管理员或 inbox owner；`PATCH`/`DELETE` 沿用 owner-or-admin 规则
- [x] 2.4 在 `channels/routes.rs` 与线程路由上关闭客服线程的通用发件：`POST /api/threads/{tid}/messages` 对 `kind='support'` 返回 400 `use_support_endpoint`；收件箱主时间线由 `threads_only` 策略返回 400 `use_thread_endpoint`；补路由单测
- [x] 2.5 新增 `/api/support` 路由树并在 `app.rs` 两个静态目录分支各挂载一次；错误沿用 `ChannelsError` 的 `{"code","message"}` 结构，补 `use_thread_endpoint` / `use_support_endpoint` / `invalid_status` / `window_closed` / `rate_limited`

## 3. 客服域接口

- [x] 3.1 inbox：`GET/POST /api/support/inboxes`、`GET/PATCH/DELETE /inboxes/{id}`；创建时生成 `public_key`、写 `channels(kind='support')` + `support_inboxes`，同事务
- [x] 3.2 坐席：`GET /inboxes/{id}/agents`、`PUT/DELETE /inboxes/{id}/agents/{identity_id}`；校验角色取值
- [x] 3.3 工单：`GET /inboxes/{id}/cases`（基于 `threads` + `support_cases` join，状态/指派人/关键词/游标）、`POST /inboxes/{id}/cases`（手工建单 = 建线程 + 侧表）、`GET/PATCH /cases/{id}`；`first_response_at`/`resolved_at`/`closed_at` 的写入时机
- [x] 3.4 工单消息：`GET /cases/{id}/messages`（复用 `list_messages(MessageScope::Thread)`）、`POST /cases/{id}/messages`（消息 + outbox 同事务）、`POST /cases/{id}/notes`（system，不入队）
- [ ] 3.5 草稿：`POST /cases/{id}/draft` 生成、`POST /cases/{id}/draft/send` 发送、草稿读取与丢弃；草稿不对客户可见
- [ ] 3.6 已读：复用通用 `POST /api/threads/{tid}/read` 与 `GET /api/channels/unread`（已可用）；工单列表徽标待前端接入
- [ ] 3.7 FAQ：`GET/POST /inboxes/{id}/faq`、`PATCH/DELETE /faq/{id}`、批量导入；写入时用 `jieba-rs` 分词并维护 `support_faq_fts`，删除/停用同步清理索引
- [x] 3.8 统计：`GET /inboxes/{id}/stats?range=` 返回工单量、未解决、首响与解决时长、来源分布
- [ ] 3.9 导出与 PII：`GET /inboxes/{id}/export`、`DELETE /api/support/contacts/{id}`（级联、保留事件墓碑）

## 4. 连接器框架与出站

> **口径修正（见 `add-email-connector`）**：本节 4.1–4.6（connector 框架、入站管道、outbox、
> worker、事务化发件）**由 `add-email-connector` 承接并实现**（其任务清单 §4/§5/§8/§9）。
> 本变更不再重复计这些任务，只保留下面的记录以免丢上下文。

- [ ] 4.1 新增 `support/connectors/mod.rs`：`Connector` trait（`provider` / `capabilities` / `verify` / `handle_hook` / `poll` / `send`）、`Capabilities`、`Inbound`、`Outbound`、`Receipt`；注册表 `BTreeMap<&'static str, Arc<dyn ConnectorFactory>>`
- [ ] 4.2 能力校验：附件、线程、最大字节、`inbound && outbound` 双向约束；注册 `provider = "webhook"` 返回 `unidirectional_not_supported`；补单测
- [ ] 4.3 入站管道：`support/inbound.rs` 归一化 → 事务（contact upsert → case upsert（必要时建线程）→ message(thread_id) → external_refs → event）→ 提交后广播；两层幂等（`support_external_refs` + `client_msg_id`）
- [ ] 4.4 outbox：`support/outbox.rs` 状态机（claim/完成/失败/回收/死信）、`ux_support_outbox_inflight` 单飞、退避序列、10 次或 24h 上限、`locked_at` 超时回收；单测覆盖每个状态迁移
- [ ] 4.5 worker：`support/worker.rs` 监督器（每 60s 对账 connector 与 worker）、outbox 消费循环（并发 4）、入站批量上限（50/轮）
- [ ] 4.6 发件入口：`POST /cases/{id}/messages` 校验状态、回复窗口、能力与体积 → 同事务写消息 + outbox；补「通用频道接口不可发件」的对偶测试

## 5. Web Widget 连接器与公开端

> **口径修正（见 `add-openfront-service`）**：公开入口（widget 资源、访客 API、webhook、SSE）
> 由独立服务 **OpenFront** 承载（`/w.js`、`/w/{key}`、`/api/w/{key}/*`、`/i/{endpoint_id}`）。
> 本节剩下的工作是**工作区侧的会话/消息/授权逻辑**，以及 `SUPPORT_LOCAL_PUBLIC=1`
> （默认关）下的本机调试挂载；生产路径不挂公开路由，`entitlement_guard` 也不再需要公开白名单。

- [ ] 5.1 `support/connectors/web_widget.rs`：`public_key` 生成与轮换、`allowed_origins`、`capabilities`（附件 true、线程 false）
- [ ] 5.2 会话：`POST /api/support/widget/{key}/session` 创建/复用联系人、发放令牌（只存 `sha256`）、TTL 与续期、绑定 `(public_key, contact_id)`
- [ ] 5.3 消息：`GET/POST /api/support/widget/{key}/messages`（`after` 游标、`client_msg_id` 幂等）、纯文本存取、字段最小化
- [ ] 5.4 实时：`GET /api/support/widget/{key}/ws?token=`，订阅该工单线程的 hub 广播，事件不带 `seq`，断线用 `after` 补齐
- [ ] 5.5 静态资源：`GET /widget/widget.js` + `GET /widget/{public_key}`，用 `include_str!` 内嵌单文件；不经过 vite；确认不与 `ServeDir`/SPA fallback 冲突
- [ ] 5.6 安全：Origin 精确匹配、CSP 与 `frame-ancestors`、IP 哈希与 UA 截断、每 IP/每令牌/每 inbox 三级限流、单条 4000 字符与 3 附件 10MB、`blocked` 联系人、每日建单上限
- [ ] 5.7 附件：复用上传与落盘，新增 `GET /api/support/files/{token}`（HMAC、TTL 10 分钟、无目录穿越、按会话校验）
- [ ] 5.8 中间件：`entitlement_guard` 白名单加入 `/widget/*` 与 widget session；其余 widget 数据接口保持受限；补中间件单测（community 放行、未授权 403、`/health` 不受影响）

## 6. 应答决策与 agent 接入

- [ ] 6.1 FAQ 匹配：分词 + `bm25` + 阈值 + 领先度判定；单测覆盖命中/边界/停用/多语言
- [ ] 6.2 策略矩阵：`auto_reply`（off/faq_only/all）× `mode`（ai/draft/human）× FAQ 命中与否，共 18 组，全部有断言
- [ ] 6.3 agent 调用：`ChatScope.subject = "support_case:{thread_id}"`，`chat_stream` 串行、20s 超时、失败降级为转人工；复用 `ChatLoopManager` 的 `running` 标志
- [ ] 6.4 护栏：工具白名单、只注入本 case 上下文与 inbox FAQ、4000 字截断、敏感信息过滤、markdown 白名单、内部路径与工具轨迹过滤；单测覆盖泄露样例
- [ ] 6.5 自动回复标记：FAQ/agent 回复在 outbox payload 上带 `auto_replied`，邮件 provider 据此写 `Auto-Submitted`
- [ ] 6.6 agent 失败与超时记录：写系统备注（不含客户内容），工单转「需人工」

## 7. 邮件连接器

> **口径修正（见 `add-email-connector`）**：邮件连接器（IMAP/MIME/SMTP/附件/凭据加密）由
> `add-email-connector` 实现；线程规则改为「同收件箱同联系人一条活跃工单，静默 42 天开新单」，
> 不再是本节原设计的「主题归一化 + 14 天」。详见 `add-email-connector/design.md`。

- [ ] 7.1 新增依赖 `async-imap`（tokio + rustls）、`mail-parser`、`lettre`（async + rustls）；确认不影响桌面随包与 `cargo build -p actforce` 产物
- [ ] 7.2 `support/connectors/email/mailbox.rs`：`Mailbox` trait + `ImapMailbox`（TLS、UID、`UIDVALIDITY`、`BODY.PEEK[]`）+ `MockMailbox`（测试用）
- [ ] 7.3 `support/connectors/email/parse.rs`：MIME 多部分、RFC 2047、HTML→纯文本（保留链接）、附件与 `cid`、退信/自动回复/`List-Id` 识别；用固定语料做单测
- [ ] 7.4 线程映射：`In-Reply-To`/`References` → `support_external_refs(message)`；回退到「归一化主题 + 发件人 + 14 天」；新线程键 `sha256(from + subject)`
- [ ] 7.5 出站：`lettre` SMTP、`Message-ID`/`In-Reply-To`/`References`/`Subject: Re:`/`X-ActForce-Case`、纯文本 + 可选 HTML、引用裁剪、附件上限、`From` 校验
- [ ] 7.6 轮询 worker：30s 间隔、`uid_validity` 变更处理、单轮 50 封上限、错误计入健康字段；`POST /connectors/{id}/test` 做 IMAP 登录 + SMTP EHLO
- [ ] 7.7 烟测：真实邮箱收发各一次；同一线程三轮往返；附件双向；自动回复与退信不建单

## 8. 前端最小面

- [ ] 8.1 `web/src/lib/support.js`：`/api/support/*` 客户端与错误码映射
- [ ] 8.2 `web/src/pages/SupportPage.jsx`：收件箱切换、工单列表（状态/指派人/未读）、会话（复用 `@actforce/chat-ui`）、回复框、`mode` 切换、草稿确认
- [ ] 8.3 `web/src/components/support/`：`CaseList`、`CaseHeader`、`ConnectorForm`（含「测试连接」与凭据脱敏）、`FaqEditor`、`AgentList`、`WidgetEmbed`（展示嵌入码与 `allowed_origins` 提示）
- [ ] 8.4 路由与导航：`App.jsx` 增加 `/support`，仅在 `support.basic` 可用时显示入口；i18n 补 `zh` / `en`
- [ ] 8.5 坐席视角的失败可见性：outbox `dead` 时在工单内展示「发送失败/重试」，草稿未发送有明确状态
- [ ] 8.6 移动端仅保证可读可用，不做专项适配（记为后续 polish）

## 9. 授权、文档与运维

- [ ] 9.1 `crates/entitlement` 的 `COMMUNITY_FEATURES` 增加 `support.basic`、`connector.email`、`connector.web_widget`；IM 渠道 feature key 预留在私有实现
- [ ] 9.2 连接器创建接 `has_feature` 校验，未授权返回 403 `feature_not_entitled`；补测试
- [ ] 9.3 新增 `docs/support-channels.md`：数据模型、API、连接器契约、应答策略、widget 嵌入与安全清单、邮件发信信誉建议（SPF/DKIM/中继）
- [ ] 9.4 更新 `docs/channels.md`：新增 `support` kind、`contact` 发送者，说明「工单 = 线程」与两层可见性
- [ ] 9.5 结构化日志与脱敏：`inbox_id`/`connector_id`/`case_id`/外部消息 id；不记录消息内容与凭据；`last_error` 过脱敏
- [ ] 9.6 运维：widget session 过期清理、`support_external_refs` 随 case 级联、outbox `dead` 告警计数

## 10. 测试与验收

- [ ] 10.1 `cargo test -p actforce-core` 通过；`cargo clippy -p actforce-core` 无新增告警
- [ ] 10.2 迁移：空库/有数据库 up → down → up；断言 `channel_messages` 行数与索引、`channel_events` 不受影响
- [ ] 10.3 路由：未登录 401、非坐席 403/404、越权发件 400、未知 kind 400、非法状态 400
- [ ] 10.4 幂等：同一外部消息重复投递（含并发）、同工单重复发件、outbox 重复认领
- [ ] 10.5 outbox：失败重试成功、死信、锁超时回收、同工单串行
- [ ] 10.6 可见性：坐席移除后 `sync` 不补发；被指派人仅可见自己工单
- [ ] 10.7 widget：Origin 拒绝、CSP 头、令牌跨收件箱失效、限流 429、封禁、附件签名过期
- [ ] 10.8 端到端烟测：创建收件箱 → 加 widget → 匿名发消息 → 建单 → FAQ 命中回复 → agent 草稿 → 人工发送 → 游客收到；再加邮件连接器跑一轮收/发
- [ ] 10.9 安全自检：公开端点无枚举、无目录穿越、无凭据回显、无内部备注泄露、无 agent 工具轨迹泄露
- [ ] 10.10 运行 `openspec validate add-support-channels --strict`

## 11. 后续独立变更（不阻塞本变更）

- [ ] 11.1 `add-im-connectors`：飞书（事件订阅 + 验签解密 + token 缓存 + 3s ACK）；
      外部用户依赖外部群/商店应用，需先验证可用范围
- [ ] 11.2 `add-im-connectors`：企业微信 `wecom_app`（内部成员）与 `wecom_kf`
      （外部微信客户，拉模式 `sync_msg` + cursor + 48h 窗口 + AES 校验）
- [ ] 11.3 平台电商评估：拼多多/抖店/京东逐家核实开放范围与资质；淘宝按「千牛插件桥接」
      或「不接」二选一（见 design.md §7），任何一家都需先做 PoC 与商务确认
- [ ] 11.4 工单增强：SLA 自动升级、排班、CSAT、批量操作、看板视图
- [ ] 11.5 widget 增强：验证码、富媒体、文件预览、多语言包、主题定制
- [ ] 11.6 发信信誉：DKIM 签名、退信处理、发信配额与频率控制
- [ ] 11.7 `add-connector-platform-auth`：若要做 ISV 模式（客户不自建应用），需要应用级凭据
      + 租户授权（`connector_apps` / `connector_authorizations`）+ 授权回调 + 多租户数据隔离；
      BYO 模式不需要（见 design.md §P2.4）
