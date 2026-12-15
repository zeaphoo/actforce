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

## 尚未实现

连接器（邮件 / 飞书 / 企微）、FAQ 检索、AI 应答与草稿、工单导出与 PII 删除、
前端客服工作台；公网入口（widget / webhook / 实时）由 `add-openfront-service` 承接。
