# Support channels（客服收件箱）

收件箱就是 `channels` 里 `kind = 'support'` 的普通频道：创建频道就是创建频道
（`POST /api/channels {kind, name}`），设置走通用的分节设置接口，连接器走通用连接器接口。
工单是它下面的 `threads` 一行，消息仍然存在 `channel_messages`（`thread_id` 指向工单）。
没有第二套消息管道，没有单独的「收件箱表」，也没有 `/api/support/inboxes`。

代码：`crates/actforce-core/src/channels/support/`；迁移：`0007_support.*`、`0008_channel_connectors.*`。

## 数据模型

| 表 | 归属 | 用途 |
|---|---|---|
| `connectors` | 通用 | 全局外部账号凭证（邮箱/未来飞书/企微/淘宝）：`provider`、`account_key`（唯一）、`config`、`secrets`（AEAD）、健康字段。**没有 `channel_id`** |
| `channel_connectors` | 通用 | 频道 ↔ 连接器多对多绑定：`(channel_id, connector_id)` 主键；同一连接器可被多个频道复用 |
| `external_contacts` | 通用 | 外部联系人，`(channel_id, external_key)` 唯一；`email` / `reply_to`；**不写入 `user_identities`** |
| `support_cases` | 客服 | 工单属性（线程 1:1 侧表）：`channel_id`、`connector_id`、`contact_id`、`subject`、`last_activity_at`、`closed_at`、`close_reason` |
| `outbox` | 通用 | 出站投递队列：`message_id` 主键、`connector_id`、`thread_id`、`state`、`attempts`、`next_attempt_at`、`locked_at`、`last_error`、`sent_at` |

外加 `channels.agent` / `channels.appearance`（见下）与
`channel_messages.external_id`（外部消息 ID，唯一索引 `ux_channel_messages_external`，用于入站幂等与 `In-Reply-To` / `References` 查找）。

不变式：

- `support_cases.closed_at IS NULL` ⇔ 工单打开；部分唯一索引
  `ux_support_cases_open_contact(channel_id, contact_id) WHERE closed_at IS NULL`
  ⇒ 一个联系人在一个收件箱里至多一条打开的工单；
- `outbox` 每行对应一条需要发出的消息（`message_id` 主键）；
- 一个连接器绑定多个频道时，入站暂时归**最早绑定**的频道（冲突规则以后再加）。

## 频道设置拆成三节

频道配置分三个独立字段，各自校验、各自字段级 PATCH（`null` 删除键 = 回到默认）：

| 节 | 列 | 接口 | support 支持的字段 |
|---|---|---|---|
| 基础 `settings` | `channels.settings` | `PATCH /api/channels/{id}/settings` | `thread_silence_minutes`（默认 `60480` = 42 天，`0` = 永不复用） |
| Agent `agent` | `channels.agent` | `PATCH /api/channels/{id}/agent` | `enabled`、`system_prompt`（工作原则，≤8000 字）、`tools`（≤16 个、去重）、`model`、`max_turns`（1..20） |
| 界面 `appearance` | `channels.appearance` | `PATCH /api/channels/{id}/appearance` | `greeting`、`offline_message`、`locale`（如 `zh-CN`） |

- `GET /api/channel-kinds` 的 `capabilities.sections` 声明每种 kind 支持哪些节
  （`chat` → `["settings"]`，`support` → `["settings","agent","appearance"]`，`dm/group_dm/category` → `[]`）；
- `PATCH /api/channels/{id}` 只改名称/话题/位置/归档，携带 `settings` 返回 400 `use_settings_endpoint`；
- 不支持某节的 kind 调用对应接口返回 400 `invalid_agent` / `invalid_appearance`；
- `chat` 的基础设置：`slowmode_secs`、`nsfw`、`default_auto_archive_minutes`。

`public_key` 已从频道设置中移除：它是公网入口标识，将来由 widget 连接器的
`connector.config` 生成（见 [openfront.md](openfront.md)）。

## 连接器（全局凭证 + 每频道绑定）

- `/api/connectors`：全局凭证的增删改查/测试/轮换密钥；任何工作区成员可建，响应永远脱敏 `***`；
- `/api/channels/{id}/connectors`：绑定/解绑/列出该频道绑定的连接器；需要频道 owner 或管理员；
- 通用频道都能绑定连接器（不只 support）；
- 同一 `(provider, direction, account_key)` 只允许一个连接器（409 `mailbox_already_bound`），
  同一邮箱地址可以分别有 inbound/outbound 两个连接器；
- 客服频道约束：**至少 1 个收件邮箱（inbound），有且只有 1 个发件邮箱（outbound）**；
  绑第二个发件邮箱返回 409 `outbound_connector_exists`（用 `replace: true` 原子替换），
  解绑/删除最后一个收件或发件邮箱返回 409 `inbound_connector_required` /
  `outbound_connector_required`；
- 入站轮询只处理 `direction = inbound/both` 且已绑定的连接器；回复只通过频道的
  `direction = outbound/both` 连接器发出。

## 可见性

工作区成员可见（普通频道语义，无坐席名单 / ACL）；修改频道/设置/绑定限 owner 或管理员。

## REST

```text
POST   /api/channels                           {kind:"support", name, topic?, settings?}
PATCH  /api/channels/{id}                      {name?, topic?, position?, archived?}
PATCH  /api/channels/{id}/settings             {thread_silence_minutes?}        字段级合并
PATCH  /api/channels/{id}/agent                {enabled?, system_prompt?, tools?, model?, max_turns?}
PATCH  /api/channels/{id}/appearance           {greeting?, offline_message?, locale?}

GET    /api/connectors
POST   /api/connectors                         {provider, direction?, account_key?, display_name?, enabled?, config?, secrets?}
GET    /api/connectors/{id}                    # secrets 一律脱敏为 ***
PATCH  /api/connectors/{id}
DELETE /api/connectors/{id}
POST   /api/connectors/{id}/test               → inbound 收件探测 {imap:{ok,error?}}；outbound 发件探测 {smtp:{ok,error?}}
POST   /api/connectors/{id}/rotate-secret

GET    /api/channels/{id}/connectors
POST   /api/channels/{id}/connectors           {connector_id, replace?}
DELETE /api/channels/{id}/connectors/{connector_id}

GET    /api/channels/{id}/support/cases        ?status=open|closed&before=&limit=
POST   /api/channels/{id}/support/cases        {subject?, contact_external_key?, contact_name?, contact_email?}
GET    /api/channels/{id}/support/stats        {total, open, closed}

GET    /api/support/cases/{thread_id}
PATCH  /api/support/cases/{thread_id}          {subject?, status?: "open"|"closed"}
GET    /api/support/cases/{thread_id}/messages ?limit=&before=&after=
POST   /api/support/cases/{thread_id}/messages {content, client_msg_id?}
POST   /api/support/cases/{thread_id}/notes    {content}   # sender_kind = system，不投递

GET    /api/support/files/{token}              # 附件签名下载
```

约束：

- 收件箱主时间线**不接受消息**（`threads_only`），`POST /api/channels/{inbox}/messages`
  返回 400 `use_thread_endpoint`；
- 工单消息必须走 `POST /api/support/cases/{id}/messages`，通用
  `POST /api/threads/{tid}/messages` 返回 400 `use_support_endpoint`；
- 同一联系人已有打开工单时再建单返回 409 `open_case_exists`；
- 内部备注以 `sender_kind = system` 落库，**不产生投递任务**；
- `connectors.secrets` 以 AEAD 加密落库（`v1:` 前缀），API 永远返回脱敏占位。

## 邮件线程归并

同一收件箱内同一个邮箱地址（同一 contact）默认归入**同一条工单**：

- 未关闭（`closed_at IS NULL`）且 `last_activity_at` 在静默窗口内（默认 42 天，
  `thread_silence_minutes = 60480`）→ 复用；
- 超出窗口 → 旧工单自动 `closed`（`close_reason = 'inactive'`），开新工单；
- `closed` 后来信 → 新工单；
- `In-Reply-To` / `References` 命中已知消息（`channel_messages.external_id`）→ 归旧工单并重开，
  不受窗口限制；
- 并发不变式：部分唯一索引 `ux_support_cases_open_contact`。

实现与任务见 `openspec/changes/add-email-connector/`。

## 出站

回复写入消息后，若工单有入站连接器（`support_cases.connector_id`）或频道绑定了连接器，
则同事务写入 `outbox`（`state='pending'`）；没有任何连接器的手工工单只落库，不投递。
worker 见 [email-connector.md](email-connector.md)。

## 对外入口归 OpenFront

**所有公网入口不在 core，而在独立服务 `actforce-openfront`**（见 [openfront.md](openfront.md)）：

| 入口 | 归属 |
|---|---|
| widget 资源 `w.js` / 访客页面 `/w/{public_key}` | OpenFront（`public_key` 属于 widget 连接器配置） |
| 访客 API `/api/w/{public_key}/*`（session / messages / SSE） | OpenFront（经 link 转发给 core） |
| 外部 webhook `POST /i/{endpoint_id}` | OpenFront（经 link 转发给 core） |
| 频道/工单/连接器/出站队列 | core（`/api/channels/*`、`/api/support/*`、`/api/connectors`） |

工作区主动拨 OpenFront（`OPENFRONT_URL` + 配对码 → `workspace_token`）；core 无公网路径。

## 尚未实现

邮箱连接器（IMAP 轮询 / MIME / 附件 / SMTP 发信 / outbox worker）已由 `add-email-connector`
实现，配置与排查见 [email-connector.md](email-connector.md)。
仍待实现：AI agent 在 thread 内自动应答（读取 `agent` 设置）、FAQ 检索、工单导出与 PII 删除、
出站附件；飞书/企微等 IM 渠道与公网 widget/webhook 入口（`add-openfront-service`）另立变更。
