# Support channels（客服收件箱）

收件箱是 `channels` 里 `kind = 'support'` 的一行，设置在 `channels.settings`；
工单是它下面的 `threads` 一行，消息仍然存在 `channel_messages`（`thread_id` 指向工单）。
没有第二套消息管道，也没有单独的「收件箱表」。

代码：`crates/actforce-core/src/channels/support/`；迁移：`0007_support.*`。

## 数据模型

只有 4 张表，其中 3 张是通用外部通道设施（不带 `support_` 前缀）：

| 表 | 归属 | 用途 |
|---|---|---|
| `connectors` | 通用 | 一个外部账号连接（邮箱/未来飞书/企微/淘宝）：`provider`、`account_key`（唯一）、`config`、`secrets`（AEAD）、健康字段 |
| `external_contacts` | 通用 | 外部联系人，`(channel_id, external_key)` 唯一；`email` / `reply_to`；**不写入 `user_identities`** |
| `support_cases` | 客服 | 工单属性（线程 1:1 侧表）：`channel_id`、`connector_id`、`contact_id`、`subject`、`last_activity_at`、`closed_at`、`close_reason` |
| `outbox` | 通用 | 出站投递队列：`message_id` 主键、`connector_id`、`thread_id`、`state`、`attempts`、`next_attempt_at`、`last_error`、`sent_at` |

外加 `channel_messages.external_id`：外部消息 ID（可空），唯一索引
`ux_channel_messages_external(channel_id, external_id) WHERE external_id IS NOT NULL`，
用于入站幂等与 `In-Reply-To` / `References` 查找。

不变式：

- `support_cases.closed_at IS NULL` ⇔ 工单打开；部分唯一索引
  `ux_support_cases_open_contact(channel_id, contact_id) WHERE closed_at IS NULL`
  ⇒ 一个联系人在一个收件箱里至多一条打开的工单；
- `outbox` 每行对应一条需要发出的消息（`message_id` 主键）。

## 收件箱设置（`channels.settings`）

按 `kinds::SupportSettings` 校验（`GET /api/channel-kinds` 的 `settings` 字段自动暴露，`public_key` 除外）：

| 字段 | 默认 | 说明 |
|---|---|---|
| `public_key` | 服务端生成 64 hex | widget 能力 key（只读，由服务端生成） |
| `auto_reply` | `"all"` | `off` / `all` |
| `greeting` | — | 招呼语 |
| `offline_message` | — | 离线文案 |
| `default_locale` | `"zh-CN"` | — |
| `thread_silence_minutes` | `60480`（42 天） | 同联系人静默超过该时长 → 新工单；`0` = 永不复用 |

`PATCH /api/channels/{id}` 对 `kind='support'` 拒绝携带 `settings`（400 `use_support_endpoint`），
设置统一走 `PATCH /api/support/inboxes/{id}`。

## 可见性

工作区成员可见（普通频道语义，无坐席名单 / ACL）；修改收件箱限 owner 或管理员。

## REST

```text
GET    /api/support/inboxes
POST   /api/support/inboxes                    {name, topic?, auto_reply?, greeting?, offline_message?,
                                                default_locale?, thread_silence_minutes?}
GET    /api/support/inboxes/{id}
PATCH  /api/support/inboxes/{id}
DELETE /api/support/inboxes/{id}

GET    /api/support/inboxes/{id}/cases         ?status=open|closed&before=&limit=
POST   /api/support/inboxes/{id}/cases         {subject?, contact_external_key?, contact_name?, contact_email?}
GET    /api/support/cases/{id}
PATCH  /api/support/cases/{id}                 {subject?, status?: "open"|"closed"}

GET    /api/support/cases/{id}/messages        ?limit=&before=&after=
POST   /api/support/cases/{id}/messages        {content, client_msg_id?}
POST   /api/support/cases/{id}/notes           {content}   # sender_kind = system，不投递

GET    /api/support/inboxes/{id}/stats         {total, open, closed}
```

约束：

- 收件箱主时间线**不接受消息**（`threads_only`），`POST /api/channels/{inbox}/messages`
  返回 400 `use_thread_endpoint`；
- 工单消息必须走 `POST /api/support/cases/{id}/messages`，通用
  `POST /api/threads/{tid}/messages` 返回 400 `use_support_endpoint`；
- 工单只能通过 `POST /api/support/inboxes/{id}/cases` 创建，通用
  `POST /api/channels/{id}/threads` 同样返回 `use_support_endpoint`；
- 通用 `POST /api/channels` 不能创建 `kind = support`，必须走 `/api/support/inboxes`；
- 同一联系人已有打开工单时再建单返回 409 `open_case_exists`；
- 内部备注以 `sender_kind = system` 落库，**不产生投递任务**。

## 邮件线程归并（计划中，`add-email-connector`）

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

工单绑定连接器（`support_cases.connector_id` 非空）时，回复会在写入消息后入队
`outbox`（`state='pending'`）；未绑定连接器的手工工单只落库，不投递。
连接器与投递 worker 尚未实现（`add-email-connector`）。

## 对外入口归 OpenFront

**所有公网入口不在 core，而在独立服务 `actforce-openfront`**（见 [openfront.md](openfront.md)）：

| 入口 | 归属 |
|---|---|
| widget 资源 `w.js` / 访客页面 `/w/{public_key}` | OpenFront |
| 访客 API `/api/w/{public_key}/*`（session / messages / SSE） | OpenFront（经 link 转发给 core） |
| 外部 webhook `POST /i/{endpoint_id}` | OpenFront（经 link 转发给 core） |
| 收件箱/工单/连接器/出站队列 | core（`/api/support/*`） |

工作区主动拨 OpenFront（`OPENFRONT_URL` + 配对码 → `workspace_token`）；core 无公网路径。

## 尚未实现

邮箱连接器（IMAP/SMTP/outbox worker）由 `add-email-connector` 承接；
AI agent 在 thread 内自动应答、FAQ 检索、工单导出与 PII 删除、前端客服工作台仍待实现；
飞书/企微等 IM 渠道与公网 widget/webhook 入口（`add-openfront-service`）另立变更。
