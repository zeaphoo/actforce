# Support channels（客服收件箱）

收件箱是 `channels` 里 `kind = 'support'` 的一行，工单是它下面的 `threads` 一行，
消息仍然存在 `channel_messages`（`thread_id` 指向工单）。没有第二套消息管道。

代码：`crates/actforce-core/src/channels/support/`；迁移：`0007_support.*`。

## 数据模型

| 表 | 用途 |
|---|---|
| `support_inboxes` | 收件箱设置（`public_key`、自动回复策略、欢迎语、分配方式、FAQ 阈值），`channel_id` 主键 |
| `support_agents` | 收件箱坐席（`agent` / `viewer`） |
| `support_contacts` | 外部联系人，按 `(inbox, external_key)` 唯一；**不写入 `user_identities`** |
| `support_cases` | 工单属性（状态/优先级/指派人/`mode`/首响/解决/关闭时间），`thread_id` 主键 |
| `support_connectors` / `support_external_refs` / `support_outbox` | 渠道连接器、外部消息映射、出站投递队列（尚未接入实现） |
| `support_faq` / `support_faq_fts` | FAQ 与分词索引（表已建，接口未实现） |
| `support_widget_sessions` | Widget 匿名会话（表已建，接口未实现） |

## 可见性

| 层 | 规则 |
|---|---|
| 收件箱（channel） | 仅坐席与管理员可见；非坐席请求返回 404，不泄露存在性 |
| 工单（thread） | 坐席、`assignee`、管理员可见；其余返回 404 |

两层分别由 `SupportVisible`（`ChannelVisibility`）与 `SupportThreadVisibility`
（`ThreadVisibility`）实现，WS 推送、`sync`、未读数共用同一判定。

## REST

```text
GET    /api/support/inboxes
POST   /api/support/inboxes                    {name, topic?, auto_reply?, greeting?, assignment?, faq_threshold?}
GET    /api/support/inboxes/{id}
PATCH  /api/support/inboxes/{id}
DELETE /api/support/inboxes/{id}

GET    /api/support/inboxes/{id}/agents
PUT    /api/support/inboxes/{id}/agents/{identity_id}   {role?}
DELETE /api/support/inboxes/{id}/agents/{identity_id}

GET    /api/support/inboxes/{id}/cases         ?status=&assignee=&before=&limit=
POST   /api/support/inboxes/{id}/cases         {subject?, contact_external_key?, contact_name?, priority?, assignee_identity_id?, tags?}
GET    /api/support/cases/{id}
PATCH  /api/support/cases/{id}                 {status?, priority?, assignee_identity_id?, tags?, mode?, subject?}

GET    /api/support/cases/{id}/messages        ?limit=&before=&after=
POST   /api/support/cases/{id}/messages        {content, client_msg_id?}
POST   /api/support/cases/{id}/notes           {content}          # sender_kind = system，不下发

GET    /api/support/inboxes/{id}/stats
```

约束：

- 收件箱主时间线**不接受消息**（能力矩阵 `threads_only`），`POST /api/channels/{inbox}/messages`
  返回 400 `use_thread_endpoint`；
- 工单消息必须走 `POST /api/support/cases/{id}/messages`，通用
  `POST /api/threads/{tid}/messages` 返回 400 `use_support_endpoint`；
- 工单只能通过 `POST /api/support/inboxes/{id}/cases` 创建，通用
  `POST /api/channels/{id}/threads` 同样返回 `use_support_endpoint`；
- 通用 `POST /api/channels` 不能创建 `kind = support`，必须走 `/api/support/inboxes`；
- 内部备注以 `sender_kind = system` 落库，**不产生投递任务**。

## 出站

工单绑定连接器（`support_cases.connector_id` 非空）时，回复会在写入消息后入队
`support_outbox`（`pending`）；未绑定连接器的手工工单只落库，不投递。
连接器与投递 worker 尚未实现（后续任务 4.x / 7.x）。

## 对外入口归 OpenFront

**所有公网入口不在 core，而在独立服务 `actforce-openfront`**（见 [openfront.md](openfront.md)）：

| 入口 | 归属 |
|---|---|
| widget 资源 `w.js` / 访客页面 `/w/{public_key}` | OpenFront |
| 访客 API `/api/w/{public_key}/*`（session / messages / SSE） | OpenFront（经 link 转发给 core） |
| 外部 webhook `POST /i/{endpoint_id}`（声明式验签） | OpenFront（经 link 转发给 core） |
| 收据箱/工单/坐席/FAQ/联系人/outbox | core（`/api/support/*`） |
| 授权判定（`license_required` 等） | core 在业务响应里返回 |

工作区主动拨 OpenFront（`OPENFRONT_URL` + 配对码 → `workspace_token`）；core 无公网路径。
本地调试可开 `SUPPORT_LOCAL_PUBLIC=1`（默认关）把公开端点临时挂回 core，不用于生产。

## 邮件线程归并（计划中，`add-email-connector`）

同一收件箱内同一个邮箱地址（同一 contact）默认归入**同一条工单**：

- 未关闭（`closed_at IS NULL`）且 `last_activity_at` 在静默窗口内（默认 42 天，
  `support_inboxes.thread_silence_minutes = 60480`）→ 复用；
- 超出窗口 → 旧工单自动 `closed`（`close_reason = 'inactive'`）+ 系统备注，开新工单；
- `resolved` 在窗口内来信 → 重开为 `open`；`closed` 后来信 → 新工单；
- `In-Reply-To` / `References` 命中已知消息 → 归旧工单并重开，不受窗口限制；
- 并发不变式：部分唯一索引 `ux_support_cases_open_contact(inbox_channel_id, contact_id)`
  `WHERE closed_at IS NULL`。

实现与任务见 `openspec/changes/add-email-connector/`。

## 尚未实现

邮箱连接器（IMAP/SMTP/outbox）由 `add-email-connector` 承接；FAQ 检索、AI 应答与草稿、
工单导出与 PII 删除、前端客服工作台、消息 `SenderKind::Contact` 仍待实现；
飞书/企微等 IM 渠道与公网 widget/webhook 入口（`add-openfront-service`）另立变更。
