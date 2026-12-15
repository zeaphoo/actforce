# Design

> **口径已修订**：见 `docs/support-channels.md`、`0007_support`、`add-email-connector`。
> 最终 schema：4 张表（`connectors` / `external_contacts` / `support_cases` / `outbox`，
> 前三个通用/客服均为中性命名）+ 收件箱设置折进 `channels.settings` + `channel_messages.external_id`。
> 没有 `support_inboxes` / `support_agents` / `support_external_refs` / `support_faq` /
> `support_widget_sessions`，也没有 `SupportVisible` / `SupportThreadVisibility` 两个 seam。
> 本文下方保留历史设计记录。

## Context

`channels` 已经是一个可用的内部频道内核（`crates/actforce-core/src/channels/`）：

| 事实 | 位置 | 对本变更的意义 |
|---|---|---|
| `ChannelKind = chat / dm / group_dm / category`，无 SQL CHECK | `models.rs`、`0004_channels.up.sql` | 加 kind 只改 Rust 枚举，不重建表 |
| `channel_messages.sender_kind` 有 `CHECK IN ('user','agent','system')` | `0004_channels.up.sql:30` | 加 `contact` 需要去 CHECK；该重建由 `add-channel-threads` 一并完成，见 §3 |
| 写入单事务：消息 + `last_message_id` + 事件 | `store::create_message` | 入站落库可直接复用，事务语义现成 |
| `client_msg_id` 部分唯一索引 | `0004_channels.up.sql` | 外部消息 ID 幂等可直接映射 |
| `channel_events` 持久游标 | `store.rs`、`ws.rs` | 客服工单不需要新的实时协议 |
| `ChannelVisibility` seam，v1 恒为 `All` | `visibility.rs` | 收件箱需要「仅坐席可见」，换实现即可 |
| `ThreadVisibility` seam（`add-channel-threads`） | `threads` 变更 | 工单是线程，权限只需换一个实现 |
| 身份：`X-Identity-Id` + 自动补建 | `routes.rs::resolve_identity` | 坐席有身份；**外部联系人没有**，见 §3 |
| agent loop：`ChatLoopManager::get_loop` + `chat_stream` | `agent-core/src/chat.rs` | 自动应答不需要新引擎 |
| 知识库：`KnowledgeStore` + FTS5 + `jieba-rs` | `agent-core`、`Cargo.toml` | FAQ 检索可复用分词与 FTS5 能力 |
| 附件：`/api/chat/upload`、`/api/chat/files/*`、`file-service` | `chat.rs`、`file-service` | 邮件/工单附件复用同一目录与清理策略 |
| 中间件：CORS → entitlement guard → 日志 | `app.rs:440` | 公开 widget 必须显式加入白名单，见 §13 |
| 依赖已有 `reqwest` / `hmac` / `sha2` / `base64` | `Cargo.toml` | 飞书/企微验签与调用不需要新依赖 |

未具备、需要本变更补上的三件事：

1. **外部参与者**：现有身份模型只有工作区成员，外部联系人既不该进 `user_identities`，
   也不该享有工作区可见性；
2. **出站投递**：`channel_events` 是日志不是队列，没有重试、退避、死信；
3. **连接器生命周期**：凭据、健康、拉模式同步游标、事件去重，目前都不存在。

前置依赖：`add-channel-threads` 提供 `threads`、`thread_members`、`channel_messages.thread_id`
与类型能力矩阵（`support` 的 `threads_only` / `posts` / `thread_list`）。

## Goals / Non-Goals

**Goals:**

- 新增一种一等频道类型：客服收件箱（`support`），一个 inbox 可挂多个 connector。
- 第一批 connector：**邮件（IMAP + SMTP）** 与 **Web Widget（可嵌入、匿名、双向）**。
- 工单语义：状态、优先级、指派人、标签、首次响应/解决时间、AI 与人工切换。
- FAQ：可维护的问答条目 + 检索 + 命中即答；未命中转 agent 或转人工。
- 所有外部消息与本地消息共用一条持久化通路（`channel_messages` + `channel_events`），
  界面与 agent 看到的是同一份数据。
- 出站**至少一次**投递，可重试、可观测、不重复发（provider 侧幂等键）。
- 外部联系人不进入工作区身份体系；客服频道不对普通工作区成员可见。
- 不新增二进制、不新增端口、不引入外部 MQ；桌面单机与小团队可直接用。

**Non-Goals:**

- 单向 Webhook 连接器（只能入不能出，见 §5.4）。
- 飞书 / 企业微信的**实现**（本变更只出设计与任务，见 §P2）；Slack、Discord、Teams 不排期。
- 淘宝 / 拼多多 / 抖店 / 京东等平台电商 IM 的实现（可行性见 §8）。
- 多租户、跨工作区隔离、坐席排班与 SLA 自动升级、质检与 CSAT 调研。
- 语音/电话、视频客服、富文本协同编辑、Widget 的文件预览增强。
- 通用线程能力本身（由 `add-channel-threads` 提供，本变更只消费）。

## Decisions

### 1. 收件箱是频道，工单是线程

| 方案 | 问题 |
|---|---|
| 复用 `chat`，一个频道一个客户 | 列表爆炸；无法表达「一个邮箱进来 N 个客户」 |
| 复用 `dm`，`recipients` 放联系人 | `recipients` 是 `user_identities` 语义，外部联系人不在其中 |
| 新增 `support` 单层，消息直接挂 inbox | 没有 per-case 状态/指派/首响时间，也无法按客户分线程 |
| 工单做成频道（`kind='support_case'`） | **`channels` 随工单量线性膨胀**，`position`/`archived`/可见性语义全被污染 |
| **收件箱 = 频道，工单 = 线程** | 频道数恒定；工单独立分页；消息、事件、实时全部复用线程层 |

`channels.kind = 'support'` 的收件箱按能力矩阵声明
`channel_messages = threads_only`、`threads = posts`、`presentation = thread_list`；
工单是它下面的线程，`support_cases` 以 `thread_id` 为主键挂 1:1 侧表。
inbox 本身不接受消息，只承载「连接器 + 坐席 + FAQ + 策略」。

### 2. 工单 = 线程，消息表不变

不新建 `support_messages`：排序、分页、编辑、删除、幂等、事件日志、附件元数据都在
`channel_messages` 上，复制一份只会产生第二条真相。工单独有的字段放在 `support_cases`
（`thread_id` 主键的 1:1 侧表），查询时 join。

好处：`GET /api/threads/{tid}/messages`、线程事件、`sync` 全部直接可用；
代价：客服线程的消息必须走客服发件路径（§7），通用线程发消息接口对 `kind='support'`
的频道必须关闭。

### 3. `sender_kind` 增加 `contact`（CHECK 由线程变更去掉）

外部联系人**不是**工作区身份：

- 不进 `user_identities`（否则「工作区全员可见」会把客户当成同事）；
- `sender_id` 存 `support_contacts.id`（`channel_messages.sender_id` 无外键，可直接放）；
- 显示名在写入时快照到 `sender_name`，联系人改名不影响历史消息。

因此 `sender_kind` 需要第四档 `contact`。`0004` 的 CHECK 不允许，但**重建已经由
`add-channel-threads` 完成**（它为了加 `thread_id` 外键必须重建 `channel_messages`，
并在同一次重建里去掉 `sender_kind` 的 CHECK）。本变更只做两件事：

- Rust 侧 `SenderKind` 增加 `Contact`；
- 不再依赖数据库 CHECK，未知值由 `SenderKind::parse` 归一。

`channel_events` 与 `channels.last_message_id` 均不受影响。

### 4. 连接器是 trait + 注册表，不是 if/else

```rust
pub struct Capabilities {
    pub inbound: bool,
    pub outbound: bool,          // 必须为 true 才允许注册，见 §5.4
    pub attachments: AttachmentSupport,
    pub threads: bool,
    pub typing: bool,
    pub read_receipts: bool,
    pub max_message_bytes: usize,
}

#[async_trait]
pub trait Connector: Send + Sync {
    fn provider(&self) -> &'static str;              // email | web_widget | feishu | wecom_kf
    fn capabilities(&self) -> Capabilities;
    async fn verify(&self) -> Result<()>;            // 凭据/连通性，供「测试」按钮
    async fn handle_hook(&self, req: HookRequest) -> Result<HookOutcome>;  // 推送型
    async fn poll(&self, cursor: &mut Cursor) -> Result<Vec<Inbound>>;     // 拉取型
    async fn send(&self, out: Outbound) -> Result<Receipt>;
}
```

要点：

- **推送与拉取并存**：邮件是轮询（IMAP UID）、企业微信微信客服是 **拉模式**（回调只通知，
  必须 `sync_msg` 拉），飞书是纯推送。trait 必须同时表达两种，否则第二阶段要重写抽象。
- `provider` 是编译期常量，注册表是 `BTreeMap<&'static str, Arc<dyn ConnectorFactory>>`，
  与 `quickpi-ai/src/providers/` 的范式一致。
- 能力声明驱动 UI 与校验（没有附件能力的渠道不接受附件；没有线程能力的渠道 `reply_to` 报错），
  而不是在业务代码里散落 `if provider == "email"`。

### 5. 入站 → 单事务落库 → 事件 → 推送

#### 5.1 归一化

```rust
pub struct Inbound {
    pub connector_id: String,
    pub provider: &'static str,
    pub external_message_id: String,   // 幂等键（必填）
    pub external_thread_key: Option<String>,
    pub contact: ContactIdentity,      // external_key + display_name + email/phone/handle
    pub content: String,
    pub attachments: Vec<Attachment>,
    pub subject: Option<String>,
    pub reply_to_external_id: Option<String>,
    pub sent_at: DateTime<Utc>,
    pub raw_meta: serde_json::Value,   // 不落消息体，只落元数据
}
```

`ContactIdentity.external_key` 是 provider 作用域内的稳定键（`email:foo@bar.com`、
`widget:<visitor_uuid>`、`feishu:ou_xxx`、`wecom_kf:wm_xxx`），用于在 inbox 内去重联系人。

#### 5.2 幂等与线程

`support_external_refs(connector_id, ref_kind, external_id) UNIQUE`：

- `ref_kind = 'message'`：外部消息 ID → `channel_messages.id`，重复投递直接返回既有消息
  （同时命中 `client_msg_id = "{provider}:{external_message_id}"` 这一层唯一索引）；
- `ref_kind = 'thread'`：外部会话键 → `support_cases.thread_id`，用于「同一邮件线程
  不新建工单」；
- `ref_kind = 'contact'`：外部联系人键 → `support_contacts.id`。

两层幂等是有意的：provider 可能重发，进程可能崩溃；`support_external_refs` 是「业务级」，
`client_msg_id` 是「消息级」，任一命中都不重复。

#### 5.3 落库

```text
BEGIN
  UPSERT support_contacts
  UPSERT support_cases（无则新建 case 线程 + 事件 thread.create）
  INSERT channel_messages (thread_id=case, sender_kind='contact', sender_id=contact_id)
  UPDATE threads SET last_message_id, message_count+1
  INSERT support_external_refs
  INSERT channel_events ('message.create', channel_id=inbox, data.thread_id=case)
COMMIT
hub.broadcast(event)         // 提交后
```

与 `store::create_message` 的既有约束完全一致（写事务、提交后广播、事件带 `seq`）。

#### 5.4 双向约束（拒绝单向 Webhook）

「渠道」在本设计里有硬定义：**能收也能回**。因此：

- 注册表在注册时校验 `capabilities().inbound && capabilities().outbound`，
  不满足直接拒绝（`unidirectional_not_supported`）；
- 不提供「通用入站 Webhook」provider：它只能把外部事件塞进工单，回复无从投递，
  客户永远收不到答案，而界面会显示「已发送」；
- provider 的回调端点（`POST /api/support/hooks/{connector_id}/{secret}`）依然存在，
  但它是**双向渠道的传输入口**，必须同时具备 `send` 实现才能启用；
- 「我们自己往客户系统 POST」这类出站通知不算 connector，属于普通工具调用，不进客服域。

### 6. 出站：`support_outbox`，不复用 `channel_events`

`channel_events` 是「发生了什么」的日志，投递需要「还要做什么」的状态机：重试次数、
下次尝试时间、锁、最后一次错误、死信。混在一起会让日志语义变脏，也会让 `sync` 查询带上
队列字段。因此单独建表。

```text
pending ──claim──> sending ──ok──> sent
   ▲                  │
   └──backoff──failed─┘
                      └──> dead（超次数或超时）
```

- **至少一次**：投递成功才置 `sent`；进程崩溃导致 `sending` 悬挂，由 `locked_at` 超时回收为
  `pending`，靠 provider 幂等键（邮件 `Message-ID`、widget `client_msg_id`、飞书 `uuid`、
  企微无幂等 → 用 `msgid` 复核）避免重复可见。
- **单飞**：`CREATE UNIQUE INDEX ux_support_outbox_inflight ON support_outbox(thread_id)
  WHERE state='sending'`，同一工单同一时刻只有一个在途投递，保证同一 case 的发件顺序。
- **退避**：`5s → 15s → 60s → 5m → 30m → 2h → 6h`，10 次或 24h 后进 `dead`，
  在 UI 上以系统消息提示「发送失败，可重试」，并提供手动重试。
- **事务内入队**：`POST /api/support/cases/{id}/messages` 在同一个事务里写消息 + 写 outbox，
  worker 在事务外投递。这样「界面显示已发送」与「投递任务存在」同生共死。
- **不自动入队**：客服线程的 `sender_kind = system` 是内部备注，永不入队；
  通用线程发消息路径也不入队（§7）。

### 7. 统一发件路径（防止绕过投递）

| 端点 | 客服线程上的行为 |
|---|---|
| `POST /api/support/cases/{id}/messages` | 写消息 + 入队（唯一合法发件路径） |
| `POST /api/threads/{tid}/messages` | 400 `use_support_endpoint` |
| `POST /api/channels/{inbox}/messages` | 400 `use_thread_endpoint`（由 `channel-kinds` 的 `threads_only` 策略给出） |
| `POST /api/support/cases/{id}/notes` | 写 `sender_kind='system'`，不入队、不下发 |
| `POST /api/support/cases/{id}/draft` | 生成草稿，不入队 |
| `POST /api/support/cases/{id}/draft/send` | 用草稿内容走发件路径 |

这条约束必须写进 spec 并由测试覆盖：只要有人从通用线程接口发消息，客户就永远收不到，
而界面上看起来「已发送」——这是最难排查的一类故障。

### 8. 可见性：两个 seam，不做 id 集合

- **频道层**：`SupportVisible`（实现 `ChannelVisibility`）只让坐席与管理员看到
  `kind='support'` 的收件箱；返回 `Only(inbox_ids)`，集合大小 = 收件箱数（个位数），
  **不随工单量增长**；
- **线程层**：`SupportThreadVisibility`（实现 `ThreadVisibility`）：
  inbox 坐席可见该 inbox 的全部工单，`assignee` 可见被指派的工单，管理员全可见；
  判定走一次带索引的查询（`support_cases` + `support_agents`），**不 materialize 工单 id**；
- 两者在 `app.rs` 构造 `ChannelsState` 时注入；`sync` 与 WS 回放按当前判定过滤，
  坐席被移出 inbox 后不再补发历史；
- 外部联系人没有身份，因此**永远**不经过这两条路径，只能走 widget 的专用端点。

上一版设计把工单做成频道，可见性必须返回「全部工单 id」，是 O(N) 的——这里修正掉了。

### 9. FAQ：检索优先，agent 兜底，人工保底

FAQ 不放 agent 的 knowledge store：knowledge 是给「会话内检索」用的，客服 FAQ 需要
命中率、命中计数、按 inbox 隔离、可人工维护。独立建表 + FTS5：

- 写入时用 `jieba-rs` 预分词（中英混合），存到 `support_faq_fts`（内容表独立，不用外部内容表，
  避免 `content_rowid` 与 TEXT 主键打架）；
- 查询同样分词，`bm25` 排序，取 top 3；
- 判定：`score >= 阈值 && 最高分与次高分差距 >= 0.15` 才命中（阈值可按 inbox 配置，
  默认 0.35），命中即用模板回复（带「以上由 FAQ 自动回复，回复『人工』转接」）；
- 未命中：`auto_reply = faq_only` 转人工；`all` 交给 agent（§10）；
- FAQ 同时以「参考知识」形式注入 agent 的 system prompt（最多 3 条），避免 agent 编造政策。

### 10. AI 应答与人工接管

每个 inbox 一个 `auto_reply` 策略，每个 case 一个 `mode`：

| `auto_reply` | 行为 |
|---|---|
| `off` | 只入库、只通知坐席，不产生任何对外回复 |
| `faq_only`（默认） | FAQ 命中直接答；未命中转人工 |
| `all` | FAQ 命中直接答；未命中交给 agent |

| case `mode` | agent 产出的处理 |
|---|---|
| `ai` | 直接对外发送（`sender_kind='agent'`） |
| `draft` | 存为草稿，等人工确认后走发件路径 |
| `human` | 不调用 agent；只做 FAQ 建议 |

护栏（全部 MUST，见 spec）：

- agent 的 `ChatScope.subject = "support_case:{thread_id}"`，history 与工单一一对应；
- **工具白名单**：只开放知识检索与话术模板，不开放 `bash` / 文件写入 / 任意 HTTP；
- 只注入本 case 的上下文 + inbox FAQ，不注入工作区文件、其他工单、内部备注；
- 输出经过：长度上限（默认 4000 字）、PII/密钥模式过滤、markdown 白名单、
  禁止输出内部路径与工具调用轨迹；
- agent 调用失败或超时（默认 20s）降级为「转人工」，不产生空回复；
- 同一 case 的 agent 调用串行（复用 `ChatLoopManager` 的 `running` 标志），
  客户连发三条不会产生三个并发回复。

### 11. 邮件 connector

> **口径修正（`add-email-connector`）**：线程归并规则改为**同收件箱同联系人一条活跃工单，
> 静默 42 天（`thread_silence_minutes = 60480`）后开新单**；直接回复（`In-Reply-To`/`References` 命中）
> 仍归旧单并重开。不再使用「主题归一化 + 14 天 + `sha256(from+subject)`」。
> 本节的 IMAP/MIME/SMTP、附件、过滤、发信信誉部分仍有效，实现由 `add-email-connector` 承接。

**入站（IMAP 轮询）**

- 每 connector 一个 worker，默认 30s 一轮（`poll_interval_secs` 可配）；
- 用 `UID FETCH` + `BODY.PEEK[]`（不置 `\Seen`），持久化 `uid_validity` + `last_uid`
  到 connector config；`uid_validity` 变化时按「重建游标 + 只信任 `Message-ID` 幂等」处理；
- 只信任 TLS（`993`/`STARTTLS`），拒绝明文；
- MIME 解析：RFC 2047 编码字、`multipart/alternative` 优先 `text/plain`，只有 HTML 时
  转纯文本（保留链接 URL）；`inline` 图片按 `cid` 关联；附件走 `file-service` 落盘，
  单封上限 25MB、单附件 10MB，超限记系统备注而不是丢弃；
- 线程：先按 `In-Reply-To` / `References` 查 `support_external_refs(ref_kind='message')`；
  未命中则用「归一化主题（去 `Re:`/`Fwd:`/`回复:`/`答复:`）+ 发件人」在 14 天内匹配；
  仍未命中则新建 case，`external_thread_key = sha256(from + normalized_subject)`；
- 循环与自动回复防护：`Auto-Submitted: auto-replied|auto-generated`、`Precedence: bulk|junk`、
  `List-Id`、`X-Auto-Response-Suppress` 命中任一 → 只存系统备注，不建 case、不自动回复；
- 空正文/纯附件/退信（`Mailer-Daemon`、`postmaster`、`multipart/report`）→ 系统备注或丢弃。

**出站（SMTP）**

- 默认走 connector 自带的 SMTP 凭据；`From` 必须是已验证的发件地址（否则显式报错）；
- 头部：`Message-ID: <{uuid}@{domain}>`、`In-Reply-To` / `References` 取 case 最近一条入站
  的 `Message-ID` 链、`Subject: Re: {subject}`、`X-ActForce-Case` 便于排查；
  自动回复额外带 `Auto-Submitted: auto-replied`；
- 正文：纯文本 + 可选 HTML；引用原文时只引用最近一条，上限 20 行（避免邮件越来越长）；
- 附件：从 `file-service` 读回，超过 provider 上限时拒绝并在 UI 提示；
- **发信域名与信誉**：不做 DKIM 签名（超出本期），文档明确建议用企业邮/邮件中继作为 SMTP，
  并要求配置 SPF/DKIM；这是产品限制，不是实现缺陷，必须在 UI 与文档中说明。

**依赖**：`async-imap`（tokio + rustls）+ `mail-parser` + `lettre`（async + rustls）。
三者都是纯 Rust，不需要外部命令行工具，桌面随包不受影响。

### 12. Web Widget

> **口径修正（`add-openfront-service`）**：本节的公网路径（`/widget/*`、`/api/support/widget/*`）
> 由独立服务 **OpenFront** 承载（`/w.js`、`/w/{public_key}`、`/api/w/{key}/*`、`/i/{endpoint_id}`），
> 访客实时用 SSE 而不是 WS。本节描述的业务语义（会话令牌、`public_key` 能力、Origin/CSP、
> 限流、附件签名、纯文本渲染）不变，只是执行位置从 core 改到 OpenFront；
> core 侧只保留工作区侧接口与 `SUPPORT_LOCAL_PUBLIC=1`（默认关）的本机调试挂载。
> widget 聊天界面运行在独立 vite 工程里（编译期内嵌），不再用 `include_str!` 单文件。
> 完整设计见 `openspec/changes/add-openfront-service/design.md`。

**形态**：`GET /widget/widget.js` 是一个 loader，注入 `<iframe src=".../widget/{public_key}">`；
`GET /widget/{public_key}` 返回内嵌的单文件 HTML/JS（`include_str!`），不经过 vite 构建，
因此不影响 `web/dist` 与打包脚本。

**会话**：

```text
POST /api/support/widget/{public_key}/session   {visitor_id?, page_url?, locale?}
  → { token, expires_at, contact_id, case_id? }
```

- `public_key` 是 inbox 上的 32 字节随机串（capability URL，可撤销/轮换，轮换即旧嵌入失效）；
- 游客身份用 localStorage 里的 `visitor_id`（uuid）标识，首次访问时由服务端创建
  `support_contacts(external_key = "widget:{visitor_id}")`；
- `token` 是 32 字节随机串，服务端只存 `sha256(token)`；TTL 7 天，`session` 可续期；
  放在 `sessionStorage`/内存里（**不用 cookie**，跨站 iframe 的第三方 cookie 已被主流浏览器拦截）；
- token 作用域严格绑定 `(public_key, contact_id)`，换 inbox 即失效。

**消息**：`GET/POST /api/support/widget/{public_key}/messages`，`client_msg_id` 幂等；
实时用 `GET /api/support/widget/{public_key}/ws?token=`，服务端订阅该工单线程的 hub 广播，
事件形如 `{"type":"message.create","data":{...}}`，**不带 `seq`**（widget 只需当前会话，
断线用 `messages?after=<id>` 补齐，不引入第二套恢复游标）。

**安全**（逐条对应 spec）：

- **Origin**：connector 的 `allowed_origins` 非空时，`Origin`/`Referer` 必须精确匹配
  （scheme+host+port）；空列表时允许任意来源，但 UI 显示风险提示并建议配置；
- **CSP**：widget 页面返回 `default-src 'self'; img-src 'self' data: blob:; connect-src 'self'`，
  `frame-ancestors` 由 `allowed_origins` 生成（空则 `*`）；**不设** `X-Frame-Options: DENY`；
- **限流**：IP 哈希 60 req/min，单 token 30 msg/min，单 inbox 600 msg/min；
  超限返回 429 `rate_limited`，不建 case、不入库；
- **体积**：单条 ≤ 4000 字符、≤ 3 个附件、≤ 10MB，超出 413/400；
- **隐私**：只存 `sha256(ip + salt)`，不存原始 IP 与 UA 全文（UA 截断 200 字符）；
- **内容**：游客内容按纯文本存与渲染（不解析 markdown/HTML），避免 XSS 与钓鱼链接伪装；
  如需链接，渲染时二次确认并加 `rel="noopener noreferrer nofollow"`；
- **附件访问**：游客上传的附件用 HMAC 签名 URL `GET /api/support/files/{token}`（TTL 10 分钟），
  agent 侧仍用 `/api/chat/files/*`；两条路径都不允许目录穿越；
- **滥用**：contact 级 `blocked` 标志、按 inbox 的每日新建 case 上限（默认 200）、
  honeypot 字段；验证码留作后续独立变更。

### 13. 公开路径与 entitlement guard

> **口径修正（`add-openfront-service`）**：公开路径整体搬到 OpenFront 后，core 不再有公开路由，
> 本节的白名单豁免一并取消；授权判定回到业务响应（`license_required`）。下面保留原文供回顾。

`entitlement_guard` 目前按路径前缀放行白名单（`app.rs:597`）。widget 是公网匿名入口，
必须显式豁免，否则私有版本在未激活时会「网站客服直接 403」，而这恰好是激活前最需要能用的功能？

相反：**客服是付费能力**，但 widget 页面本身必须可加载（否则连许可证提示都显示不出来）。
因此采用「页面公开、数据受限」：

- `GET /widget/*`、`GET /widget/widget.js` → 公开（静态资源，不含业务数据）；
- `POST /api/support/widget/{key}/session` → 公开，但**只返回** `{token, inbox 展示名}`，
  不返回工单列表、不出站任何 agent 内容；
- `GET/POST /api/support/widget/{key}/messages`、`/ws` → 进入 entitlement 检查；
  未授权版本返回 `403 license_required`，widget 显示「服务未启用」；
- 公开路径必须与限流同批上线；不允许「先公开、后补限流」。

### 14. 凭据存储

- connector 的 `secrets` 字段是 JSON，用 AEAD（`chacha20poly1305` 或 `aes-gcm`）加密后落库；
  密钥来源优先级：OS 钥匙串（后续）→ `ACTFORCE_SECRET_KEY`（32 字节 base64）→
  数据目录下 `secrets.key`（首次生成，权限 0600）；
- API 返回 `secrets` 时永久脱敏为 `{"password":"***"}` 形状的占位，只有「是否已配置」可见；
- 修改凭据只做字段级覆盖（未提供的字段保持原值），支持「不改变密码只改端口」这类操作；
- 日志、错误信息、`last_error` 都要过一遍凭据脱敏，禁止把 SMTP 密码写进 `support_connectors.last_error`。

### 15. 前端最小面

| 文件 | 内容 |
|---|---|
| `web/src/pages/SupportPage.jsx` | inbox 切换、工单列表（状态/指派人筛选）、会话（复用 `@actforce/chat-ui` 的消息列表）、回复框、`mode` 切换、草稿确认 |
| `web/src/components/support/` | `CaseList`、`CaseHeader`、`ConnectorForm`、`FaqEditor`、`AgentList`、`WidgetEmbed` |
| `web/src/lib/support.js` | 全部 `/api/support/*` 调用与类型 |
| `web/src/App.jsx` | `/support` 路由 + 顶部导航项（仅在 `support.basic` 可用时显示） |

刻意不做：拖拽上传之外的富交互、工单批量操作、看板视图、快捷键、移动端适配优化。
这些属于后续「polish」变更，不阻塞联调。

### 16. 运维与可观测

- connector 健康：`status` / `last_inbound_at` / `last_outbound_at` / `last_error` /
  `consecutive_failures`，`POST /api/support/connectors/{id}/test` 手动探测；
- worker 监督：每 60s 对账一次「哪些 connector 应该有 worker」，按 `updated_at` 重启；
  单进程内不做分布式锁（SQLite 已限制单机）；
- 日志：记录 `inbox_id` / `connector_id` / `case_id` / provider 消息 ID，
  **不记录消息内容与凭据**；
- 保留：`support_contacts` 与工单数据默认永久保留，提供 `DELETE /api/support/contacts/{id}`
  做 PII 删除（级联删 case 消息与外部引用，事件保留墓碑）；
- 清理：widget session 过期 30 天清理；`support_external_refs` 随 case 删除级联。

## 第二阶段：飞书与企业微信（设计，不在本变更实现）

### P2.1 飞书（Lark）

| 环节 | 做法 |
|---|---|
| 应用形态 | 「自建应用」服务本租户成员；**外部用户**需「外部群机器人」或商店应用，单聊外部用户受可用范围限制 |
| 订阅 | 事件订阅 v2（长连接或 HTTP 回调），关注 `im.message.receive_v1`、`im.chat.member.bot.added_v1` |
| 校验 | 首次 `challenge` 原样回显；`X-Lark-Signature = sha256(timestamp + nonce + encrypt_key + body)`；`encrypt` 用 AES-256-CBC（key = sha256(encrypt_key)，iv 取密文前 16 字节） |
| 令牌 | `tenant_access_token/internal`，缓存 2h，提前 5 分钟刷新；401 失效时清缓存重试一次 |
| 发送 | `im/v1/messages?receive_id_type=chat_id|open_id`，`msg_type: text|post`，`content` 是 JSON 字符串 |
| 幂等 | `event_id` + `message_id` 双键；**3 秒内 ACK**，业务异步处理，否则飞书重推 |
| 账号 | 客服场景需要把 agent 的身份映射成「应用机器人」，群里要能 @ 才应答（可配置） |

### P2.2 企业微信（WeCom）

必须区分两条完全不同的通路：

| 通路 | 适用 | 机制 |
|---|---|---|
| 应用消息（`wecom_app`） | **内部成员** | 回调 + `message/send`；不能给外部微信客户发消息 |
| 微信客服（`wecom_kf`） | **外部微信客户** | 回调只通知，必须 `kf/sync_msg` **拉取**（`cursor`+`token`），再 `kf/send_msg` 回 |

`wecom_kf` 的硬约束：

- **拉模式**：`cursor` 是持久游标，必须落库；回调丢失不影响（下一轮拉取仍能拿到）；
- **48 小时窗口**：客户最后一条消息后 48 小时内可主动发消息，超出需要额外权限/模板，
  超出时 UI 必须禁用回复并提示（而不是投递失败）；
- **加解密**：回调 `msg_signature = sha1(sort(token, timestamp, nonce, encrypt))`，
  `EncodingAESKey`(base64) 解 AES-CBC，明文尾部校验 `corp_id`；
- **令牌**：`gettoken?corpid&corpsecret`，缓存 7200s；
- **去重**：`msgid` 唯一；`sync_msg` 会返回重复事件（游标重叠），必须靠 `msgid` 幂等；
- 微信客服需要独立的「客服账号」与「接收消息服务器」配置，接入前有平台侧准备清单。

### P2.3 抽象如何容纳两者

- `Connector::handle_hook` 覆盖飞书（推送）与企微回调（通知）；
- `Connector::poll` 覆盖邮件（IMAP UID）与 `wecom_kf`（`sync_msg` cursor）；
- 两者都产出 `Inbound`，落库路径完全一致，因此**新增一家 IM 不改客服域代码**，
  只加一个 provider 文件 + 一条迁移（若需要新配置字段）；
- worker 调度器按 `provider` 决定是「起推送端点」还是「起轮询任务」，两者可以并存。

### P2.4 应用归属：客户自建 vs 服务商（ISV）

这是接入前必须先定的一个产品问题：凭据存在哪、谁做审核、能不能「装上就能用」。

| 平台 | 客户自建应用（BYO） | 服务商 / ISV 应用 | 聊天能力的真实门槛 |
|---|---|---|---|
| 飞书 | **可行**：企业管理员在自己租户建「自建应用」，拿 App ID / Secret，无平台审核 | 需服务商入驻 + 应用审核 + 商店上架（或代开发） | 内部成员：自建即可；**外部用户单聊：需商店应用**，外部群通常可用（以官方为准） |
| 企业微信 | **可行**：企业管理员建自建应用，配回调 URL 与可信 IP | 需服务商注册 + 应用市场上架 / 代开发 + 逐企业授权 | 内部成员：自建即可；**外部微信客户：只能走微信客服（kf）**，需客服账号与 kf secret |
| 淘宝 / 天猫 | **不可行**：没有面向商家的自助会话 API | 必须 ISV（服务市场入驻 + 类目/应用审核 + 商家订购） | 只有 ISV 路径；千牛插件也属服务市场应用 |
| 拼多多 / 抖店 / 京东 | 一般不可行或受限 | 以 ISV + 店铺授权为主（需逐家核实） | 需资质 |

两种模式在实现上的差别，比「换个 URL」大得多：

| | 自带应用（BYO） | 平台应用（ISV） |
|---|---|---|
| 凭据粒度 | 每个 connector 一套（本设计已支持） | 应用级 `app_id/secret` + 每租户 `access_token` / `suite_ticket` |
| 授权链路 | 无：客户自己建、自己贴、自己配回调 | 授权码 / 安装回调换 token，需 `state` 防重放、token 续期与失效重试 |
| 回调路由 | 客户各自的回调 URL | 单一回调，按 `corp_id` / `tenant_key` 路由到租户 |
| 数据隔离 | 天然（一个部署一个租户） | 必须显式隔离：同一进程多租户，工单与联系人不得串 |
| 资质与周期 | 无，分钟级 | 企业认证 + 审核 + 上架，周级 |

**结论**：

1. 开源与自托管场景**只做 BYO**。本设计的 credential 模型已经是「每个 connector 一套」
   （§14），不需要新增表，也不需要平台资质。
2. 只有当客户不愿自己建应用时，才需要 ISV 模式：新增 `connector_apps`（应用级）+
   `connector_authorizations`（租户级）+ 授权回调端点，作为独立变更
   `add-connector-platform-auth`；那是一个多租户问题，不应塞进客服域。
3. 淘宝只能走 ISV，意味着它不是一个「connector」，而是一个「渠道产品」：要公司资质、要审核、
   要商家订购。这是它进不了第一期的根本原因，与技术难度无关。
4. 反过来，邮件与 widget 没有平台方，所以才能第一天就用——这是选它们做第一期的另一个理由。

## 平台电商 IM 的可行性（淘宝等）

> 应用归属（客户自建 vs ISV）的差别见 §P2.4：淘宝没有「商家自助」路径，只有 ISV 路径，
> 这决定了它的接入周期以「月」为单位。

先给结论，再给依据。

**结论**：淘宝/天猫的 C 端会话**不能**作为像邮件/飞书那样的双向 connector 接入；
它是「商务 + 资质 + 平台审核」问题，不是纯技术问题。

| 平台 | 公开双向会话 API | 现实路径 | 评估 |
|---|---|---|---|
| 淘宝/天猫（旺旺/千牛） | 无面向第三方的 C 端消息 API；开放平台以交易/商品/物流/售后为主 | 千牛工作台插件（服务市场 ISV，需企业资质 + 类目审核 + 上架审核），插件跑在商家千牛客户端内 | 周期长；只能服务授权商家；不适合作为 SaaS 通用 connector |
| 拼多多 | 开放平台对**授权 ISV** 提供客服消息能力（需核实资质与审核口径） | 商家授权 + 应用审核 | 需商务确认 |
| 抖店 | 开放平台有 IM/客服相关能力（需核实开放范围） | 同上 | 需商务确认 |
| 京东（咚咚） | 商家开放平台对 ISV 提供咚咚客服接口（需核实） | 同上 | 需商务确认 |
| 小红书 | 无公开的双向客服 API | 官方客服工具/人工 | 不可接 |

因此本设计**不承诺**任何平台电商 connector，并给出两条可选路线，供产品决定：

1. **插件桥接（合规，推荐）**：actforce 暴露 `/api/support/plugin-bridge/*`（双向 HTTP + 长轮询），
   商家侧安装一个轻量插件（千牛插件或浏览器扩展），插件负责「读页面消息 → POST 给 actforce」
   与「长轮询取回复 → 填入输入框」。对客服域而言它就是一家 provider，`capabilities.inbound/outbound`
   都为 true，符合本设计的抽象；但它依赖商家本地运行，且插件本身要过平台审核。
2. **不接，做「迁移」**：引导客户把咨询入口迁到邮件 / 官网 widget / 企业微信客服，
   把平台电商 IM 只作为「历史数据导入」与「工单来源标注」，不做实时双向。

不建议的路线：逆向旺旺协议、驱动千牛网页版（违反平台条款、随时失效、账号风险高）。
**所有平台能力以官方文档与商务确认为准**；任何一家在 PoC 通过前都不进入排期。

## 数据模型

```sql
-- 0007_support.up.sql（节选；以最终迁移为准）
-- 前置：add-channel-threads 已提供 threads / thread_members / channel_messages.thread_id，
--       并已去掉 sender_kind 的 CHECK。本迁移不改 channels 与 channel_messages 的结构。

CREATE TABLE IF NOT EXISTS support_inboxes (
    channel_id        TEXT PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE,
    public_key        TEXT NOT NULL UNIQUE,          -- widget capability key
    auto_reply        TEXT NOT NULL DEFAULT 'faq_only',  -- off | faq_only | all
    greeting          TEXT,
    offline_message   TEXT,
    business_hours    TEXT NOT NULL DEFAULT '{}',
    default_locale    TEXT NOT NULL DEFAULT 'zh-CN',
    assignment        TEXT NOT NULL DEFAULT 'manual',    -- manual | round_robin
    faq_threshold     REAL NOT NULL DEFAULT 0.35,
    created_at        DATETIME NOT NULL,
    updated_at        DATETIME NOT NULL
);

CREATE TABLE IF NOT EXISTS support_agents (
    inbox_channel_id  TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    identity_id       TEXT NOT NULL,
    role              TEXT NOT NULL DEFAULT 'agent',     -- agent | viewer
    created_at        DATETIME NOT NULL,
    PRIMARY KEY (inbox_channel_id, identity_id)
);

CREATE TABLE IF NOT EXISTS support_connectors (
    id                    TEXT PRIMARY KEY,
    inbox_channel_id      TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    provider              TEXT NOT NULL,                 -- email | web_widget | feishu | wecom_kf
    display_name          TEXT NOT NULL DEFAULT '',
    enabled               INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    config                TEXT NOT NULL DEFAULT '{}',    -- 非敏感（host/port/uid_validity/...）
    secrets               TEXT NOT NULL DEFAULT '{}',    -- AEAD 加密后的 JSON
    allowed_origins       TEXT NOT NULL DEFAULT '[]',
    status                TEXT NOT NULL DEFAULT 'pending', -- pending|healthy|error|disabled
    last_inbound_at       DATETIME,
    last_outbound_at      DATETIME,
    last_error            TEXT,
    consecutive_failures  INTEGER NOT NULL DEFAULT 0,
    created_at            DATETIME NOT NULL,
    updated_at            DATETIME NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_support_connectors_inbox ON support_connectors(inbox_channel_id, provider);

CREATE TABLE IF NOT EXISTS support_contacts (
    id                TEXT PRIMARY KEY,
    inbox_channel_id  TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    external_key      TEXT NOT NULL,                     -- email:foo@bar / widget:<uuid> / ...
    display_name      TEXT NOT NULL DEFAULT '',
    avatar_url        TEXT,
    email             TEXT,
    phone             TEXT,
    locale            TEXT,
    attributes        TEXT NOT NULL DEFAULT '{}',
    blocked           INTEGER NOT NULL DEFAULT 0 CHECK (blocked IN (0, 1)),
    first_seen_at     DATETIME NOT NULL,
    last_seen_at      DATETIME NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_contacts_key ON support_contacts(inbox_channel_id, external_key);

CREATE TABLE IF NOT EXISTS support_cases (
    thread_id              TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    inbox_channel_id       TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    connector_id           TEXT REFERENCES support_connectors(id) ON DELETE SET NULL,
    contact_id             TEXT NOT NULL REFERENCES support_contacts(id) ON DELETE CASCADE,
    external_thread_key    TEXT,
    subject                TEXT,
    status                 TEXT NOT NULL DEFAULT 'open',    -- open|pending|resolved|closed
    priority               TEXT NOT NULL DEFAULT 'normal',  -- low|normal|high|urgent
    assignee_identity_id   TEXT,
    tags                   TEXT NOT NULL DEFAULT '[]',
    mode                   TEXT NOT NULL DEFAULT 'ai',      -- ai|draft|human
    last_inbound_message_id TEXT,                            -- 邮件线程用
    first_response_at      DATETIME,
    resolved_at            DATETIME,
    closed_at              DATETIME,
    created_at             DATETIME NOT NULL,
    updated_at             DATETIME NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_support_cases_inbox ON support_cases(inbox_channel_id, status, updated_at DESC);
CREATE INDEX IF NOT EXISTS ix_support_cases_assignee ON support_cases(assignee_identity_id, status);
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_cases_thread
    ON support_cases(connector_id, external_thread_key) WHERE external_thread_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS support_external_refs (
    id            TEXT PRIMARY KEY,
    connector_id  TEXT NOT NULL REFERENCES support_connectors(id) ON DELETE CASCADE,
    ref_kind      TEXT NOT NULL,      -- message | thread | contact
    external_id   TEXT NOT NULL,
    thread_id     TEXT,
    message_id    TEXT,
    contact_id    TEXT,
    created_at    DATETIME NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_refs ON support_external_refs(connector_id, ref_kind, external_id);

CREATE TABLE IF NOT EXISTS support_outbox (
    id               TEXT PRIMARY KEY,
    connector_id     TEXT NOT NULL REFERENCES support_connectors(id) ON DELETE CASCADE,
    thread_id        TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    message_id       TEXT NOT NULL REFERENCES channel_messages(id) ON DELETE CASCADE,
    idempotency_key  TEXT NOT NULL,
    payload          TEXT NOT NULL DEFAULT '{}',
    state            TEXT NOT NULL DEFAULT 'pending',  -- pending|sending|sent|failed|dead
    attempts         INTEGER NOT NULL DEFAULT 0,
    next_attempt_at  DATETIME NOT NULL,
    locked_at        DATETIME,
    last_error       TEXT,
    created_at       DATETIME NOT NULL,
    sent_at          DATETIME
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_outbox_msg ON support_outbox(connector_id, message_id);
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_outbox_inflight ON support_outbox(thread_id) WHERE state = 'sending';
CREATE INDEX IF NOT EXISTS ix_support_outbox_due ON support_outbox(state, next_attempt_at);

CREATE TABLE IF NOT EXISTS support_faq (
    id                TEXT PRIMARY KEY,
    inbox_channel_id  TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    question          TEXT NOT NULL,
    answer            TEXT NOT NULL,
    tags              TEXT NOT NULL DEFAULT '[]',
    locale            TEXT,
    enabled           INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    hit_count         INTEGER NOT NULL DEFAULT 0,
    created_at        DATETIME NOT NULL,
    updated_at        DATETIME NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS support_faq_fts USING fts5(
    faq_id UNINDEXED, tokens, tokenize = 'unicode61'
);

CREATE TABLE IF NOT EXISTS support_widget_sessions (
    id            TEXT PRIMARY KEY,
    connector_id  TEXT NOT NULL REFERENCES support_connectors(id) ON DELETE CASCADE,
    contact_id    TEXT NOT NULL REFERENCES support_contacts(id) ON DELETE CASCADE,
    thread_id     TEXT,
    token_hash    TEXT NOT NULL,
    origin        TEXT,
    ip_hash       TEXT,
    user_agent    TEXT,
    created_at    DATETIME NOT NULL,
    last_seen_at  DATETIME NOT NULL,
    expires_at    DATETIME NOT NULL,
    revoked_at    DATETIME
);
CREATE INDEX IF NOT EXISTS ix_support_sessions_expiry ON support_widget_sessions(expires_at);
```

`0007_support.down.sql` 逆序：删 `support_*` 全部表与 FTS 影子表。
`channel_messages` / `threads` 由 `add-channel-threads` 管理，本变更的回滚不碰它们。

## 关键流程

### 入站（以邮件为例）

```text
IMAP worker（每 30s）
  → UID FETCH 新邮件
  → mail-parser 解析 + 附件落盘
  → 循环/退信/自动回复检测 → 只存系统备注则结束
  → 归一化成 Inbound
  → 事务：contact upsert → case upsert（可能新建 case 线程 + thread.create 事件）
          → channel_messages(thread_id=case, sender_kind='contact') → external_refs → channel_events
  → 广播（坐席界面实时可见）
  → 回复决策（FAQ → agent → 人工）
```

### 回复决策

```text
FAQ top1 分数 >= 阈值 且 领先次优 >= 0.15 ?
  ├── 是 → 渲染模板 → 统一发件（sender_kind='agent'，source='faq'）
  └── 否 → inbox.auto_reply
            ├── off       → 仅通知坐席
            ├── faq_only  → 仅通知坐席（可一键生成草稿）
            └── all       → agent chat_stream（串行、20s 超时、工具白名单）
                              ├── mode=ai    → 统一发件
                              ├── mode=draft → 存草稿，坐席确认后发件
                              └── mode=human → 不调用，仅建议
```

### 出站

```text
POST /api/support/cases/{id}/messages
  → 校验 case 状态/48h 窗口/附件能力
  → 事务：channel_messages('user'|'agent') + support_outbox(pending) + channel_events
  → worker 认领（inflight 唯一索引）→ Connector::send
      ├── 成功 → sent
      └── 失败 → attempts+1 / next_attempt_at 退避 → failed → （超限）dead + 系统消息
```

## Risks / Trade-offs

- **[公网匿名端点]** → widget 是本产品第一个无身份入口：必须限流 + Origin + token 作用域 +
  纯文本渲染 + 不泄露内部数据；公开路径与限流同批上线，不允许分批。
- **[邮件信誉]** → 不做 DKIM，直连 SMTP 容易被判垃圾；文档与 UI 明确要求用企业邮/中继，
  并在 connector 创建时给出 SPF/DKIM 检查清单。
- **[至少一次投递导致重复]** → provider 幂等键（`Message-ID`/`uuid`/`msgid`）+ 本地
  `ux_support_outbox_msg`；企微无幂等键，需在发送前用 `msgid` 复核，必要时降级为「人工确认重发」。
- **[依赖线程变更]** → 本变更以 `add-channel-threads` 为前提；若线程层延期，客服无法落地。
  两个变更分开验收，但上线顺序固定：先 0005/0006（线程、已读），后 0007。
- **[工单量增长]** → `channels` 只有收件箱（个位数），工单在线程表（万级）；
  可见性只到 inbox 粒度，`support_cases` 按 `(inbox, status)` 与 `(assignee, status)` 建索引，
  列表与未读都走索引，不扫全表。
- **[AI 乱答与越权]** → 策略默认 `faq_only`（不是 `all`）、默认 `mode=draft`（不是 `ai`）、
  工具白名单、输出过滤；风险由默认值兜住，而不是靠 prompt。
- **[`sync` 事件过滤与可见性]** → `SupportVisible` 与 `SupportThreadVisibility` 必须同时作用于
  `sync` 与 WS 回放，否则坐席被移除后仍能补齐历史；用假实现单测覆盖。
- **[前端范围膨胀]** → 严格只做 «能用»：列表 + 会话 + 回复 + 设置四块，其余延后。
- **[SQLite 单写者]** → 邮件批量入站与 outbox 投递写同一库；用「单事务 + 小批量（≤50 封/轮）」
  控制写放大，超过再考虑分库/Postgres（协议不变）。
- **[平台电商不可控]** → 不承诺、不排期；先做 PoC 与商务确认，避免为一个渠道重构抽象。

## Migration Plan

1. 先完成 `add-channel-threads`（0005）：线程、能力矩阵、`channel_messages.thread_id`。
2. 落 `0007_support.up.sql` / `.down.sql`；在空库与有工单的库上各跑一次 up → down → up，
   校验 `threads` / `channel_messages` 未受影响（本变更不改它们）。
3. 落 `support/` 域模型与 store（inbox / case / contact / faq / agents），单测覆盖
   「inbox 不收消息」「工单线程必须走发件路径」「联系人唯一键」。
4. 落 `SupportVisible` 与 `SupportThreadVisibility` 并在 `app.rs` 注入；单测证明普通成员
   看不到客服频道、坐席被移除后 `sync` 不再补发、被指派人只可见自己的工单。
4. 落 `Connector` trait + 注册表 + `web_widget` provider（先做无外部依赖的一家）；
   端到端跑通「匿名会话 → case → 坐席回复 → 游客收到」。
5. 落 `support_outbox` 与 worker（退避、单飞、死信、超时回收），单测覆盖状态机。
6. 落邮件 provider：`Mailbox` trait + `ImapMailbox` + `MockMailbox`，用 MIME 语料做解析与线程单测；
   再接通真实 IMAP/SMTP 做烟测。
7. 落 FAQ（分词 + FTS5 + 阈值）与回复决策（FAQ → agent → 人工），覆盖策略矩阵与超时降级。
8. 落前端 `/support` 最小面与 widget 单文件；补 `docs/support-channels.md`。
9. 安全与运维：限流、Origin/CSP、签名附件、凭据加密、健康与日志；跑一遍公开端点渗透自检清单。
10. 第二阶段的 `add-im-connectors` 变更：飞书、`wecom_kf`，复用本变更的 provider 抽象与 outbox。

## Open Questions

1. 客服在社区版是否属于「免费能力」？本设计按「`support.basic` + 邮件 + widget 免费，
   IM 渠道付费」实现；若产品决定全免费，只需把两个 feature key 加进 `COMMUNITY_FEATURES`。
2. 工单号是否需要人类可读编号（`#2026-0001`）？本设计暂用线程 ID，若要编号需额外序列表。
3. 坐席回复是否要求「双人复核」（draft 强制审核）？当前按 case `mode` 单档控制，未做审批流。
4. 邮件正文是否要保留原始 HTML（用于渲染历史邮件）？当前转纯文本，若需要则要在附件目录
   存原始 `.eml` 并做安全渲染，属于后续增强。
5. 淘宝等平台电商是否进入路线图，取决于商务/资质结论（§8）；在此之前不排期。
