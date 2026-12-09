# Spec Delta

## Purpose

把团队频道与消息合并进 ActForce 主进程，使用现有 SQLite、身份体系与中间件，为频道页面、
agent 协作与后续多端同步提供稳定的持久化与 REST 契约。本能力只描述数据、权限与 HTTP 接口；
实时传输见 `channels-realtime`。

## ADDED Requirements

### Requirement: 部署形态

频道能力 SHALL 作为 `actforce-core` 的内部模块随主进程启动，MUST NOT 作为独立二进制或独立
服务端口存在。频道数据 MUST 与主进程共用同一个 SQLite 数据库连接池。系统 MUST NOT 为频道
能力引入 Postgres 或内存存储实现。

#### Scenario: 单一进程启动

- **WHEN** 启动 `actforce` 且数据目录为空
- **THEN** 迁移 `0004_channels` 自动执行，`channels`、`channel_messages`、`channel_events` 三张表被创建，进程只监听 `ACTFORCE_PORT` 一个端口

#### Scenario: 不残留独立服务

- **WHEN** 构建 workspace
- **THEN** 不存在 `teamchat` 包或 `teamchat-server` 二进制，随包脚本的二进制列表无需包含频道服务

#### Scenario: 回滚迁移

- **WHEN** 在已有数据库上执行 `0004_channels.down.sql`
- **THEN** 三张表被删除，现有 AI 会话相关表与数据不受影响

### Requirement: 频道记录

系统 SHALL 持久化频道的 `id`、`kind`、`name`、`topic`、`position`、`owner_identity_id`、
`last_message_id`、`recipients`、`archived` 与时间字段。`kind` MUST 属于
`text` / `dm` / `group_dm` / `category`，并由服务端校验；系统 MUST NOT 依赖数据库 CHECK 约束
限制 `kind`。`id` MUST 全局唯一。

#### Scenario: 创建文本频道

- **WHEN** 身份 A 提交 `{"name":"产品讨论","kind":"text"}`
- **THEN** 返回 200 与频道对象，`owner_identity_id` 为 A，`archived` 为 false，列表中可见

#### Scenario: 文本频道缺少名称

- **WHEN** 提交 `{"kind":"text"}` 且 `name` 为空
- **THEN** 返回 400，不创建记录

#### Scenario: 私聊频道缺少参与者

- **WHEN** 提交 `{"kind":"dm"}` 且 `recipients` 为空
- **THEN** 返回 400，不创建记录

#### Scenario: 列表顺序稳定

- **WHEN** 存在多个 `position` 不同的未归档频道
- **THEN** 列表按 `position`、再按 `id` 升序返回，重复请求顺序一致

### Requirement: 可见性与成员语义

不同类型的频道未来的成员机制不同，且可能是动态的。v1 SHALL 将所有频道设为工作区全员可见。
系统 MUST 通过单一服务端判定决定某身份可见的频道集合，MUST NOT 在各 handler 内联"全员可见"。
`recipients` 在 v1 MUST NOT 参与鉴权，只用于展示与私聊识别。所有读取路径（列表、详情、
消息、同步、WS 推送）MUST 使用同一判定。

#### Scenario: 新频道对所有身份可见

- **WHEN** 身份 A 创建一个文本频道，身份 B 请求频道列表
- **THEN** B 能看到该频道，无需任何成员记录

#### Scenario: 私聊参与者不限制读取

- **WHEN** 一个 `dm` 频道包含 A 与 B，身份 C 请求该频道消息
- **THEN** v1 返回 200；`recipients` 不构成访问限制

#### Scenario: 归档频道默认隐藏

- **WHEN** 频道被归档
- **THEN** 默认列表不返回它，但直接 `GET` 与消息读取仍返回 200

#### Scenario: 未知类型

- **WHEN** 创建请求的 `kind` 不在受支持集合中
- **THEN** 返回 400，不写入记录

### Requirement: 频道修改与删除权限

系统 SHALL 仅允许频道 `owner_identity_id` 本人或管理员修改、归档、删除频道。非所有者且非
管理员的身份 MUST 收到 403。删除频道 MUST 级联删除该频道的消息。

#### Scenario: 所有者修改

- **WHEN** 所有者把 `topic` 改为新值
- **THEN** 返回更新后的频道，`updated_at` 变化

#### Scenario: 非所有者修改

- **WHEN** 非所有者、非管理员提交修改
- **THEN** 返回 403，数据库不变

#### Scenario: 管理员修改

- **WHEN** 管理员的身份提交修改
- **THEN** 修改成功

#### Scenario: 删除级联

- **WHEN** 所有者删除一个已有 10 条消息的频道
- **THEN** 频道与 10 条消息都不再可查询，频道删除事件仍保留在 `channel_events`

### Requirement: 身份鉴权

所有频道 REST 接口 MUST 要求 `X-Identity-Id` 请求头。缺失时 MUST 返回 401。系统 MUST 校验
该身份存在于 `user_identities`；不存在时 SHALL 按现有匿名流程补建。请求体中的发送者字段
MUST 被忽略。

#### Scenario: 缺少身份头

- **WHEN** 不带 `X-Identity-Id` 请求 `GET /api/channels/`
- **THEN** 返回 401 与 `{"code":"identity_required"}`

#### Scenario: 伪造发送者

- **WHEN** 身份 A 在创建消息的请求体里写 `sender_id: "B"`
- **THEN** 落库的 `sender_id` 仍为 A

#### Scenario: 匿名身份自动补建

- **WHEN** 携带一个未在 `user_identities` 中出现的新 id 请求频道列表
- **THEN** 该身份被创建，请求正常返回

### Requirement: 消息记录与顺序

系统 SHALL 持久化消息的 `id`、`channel_id`、`sort_key`、`sender_id`、`sender_kind`、
`sender_name`、`content`、`embeds`、`attachments`、`mentions`、`pinned`、`message_type`、
`reference_id`、`root_id`、`edited_at` 与 `created_at`。频道内分页 MUST 按 `sort_key` 数值
排序并以 `id` 兜底，MUST NOT 按 `id` 字符串比较排序。

#### Scenario: 写入后立即可查

- **WHEN** 身份 A 在频道 C 发送 `hello`
- **THEN** 消息带 `sender_id = A`、`sender_kind = user`、非空 `sort_key`，随后 `GET` 列表可见

#### Scenario: 排序不受 id 长度影响

- **WHEN** 同一频道存在多个 `sort_key` 不同、字符串长度不同的消息
- **THEN** 列表严格按 `sort_key` 数值顺序返回

#### Scenario: 类别频道禁止发消息

- **WHEN** 向 `kind = category` 的频道发送消息
- **THEN** 返回 400，不写入消息与事件

### Requirement: 分页契约

`GET /api/channels/{id}/messages` SHALL 支持 `limit`（默认 50，上限 100）、`before` 与
`after`，参数值为消息 `id`。`before` 与 `after` MUST NOT 同时提供。无法解析的游标 MUST
返回 400 `invalid_cursor`。响应 MUST 按时间正序返回消息数组。

#### Scenario: 向前翻页

- **WHEN** 用某条消息 id 作为 `before` 请求
- **THEN** 只返回 `sort_key` 更小的消息，按正序排列，条数不超过 `limit`

#### Scenario: 断线后补齐

- **WHEN** 客户端持有最后一条消息 id 并请求 `after`
- **THEN** 返回该消息之后新增的消息，包含其他身份发送的消息

#### Scenario: 冲突游标

- **WHEN** 同时提供 `before` 与 `after`
- **THEN** 返回 400，不执行查询

#### Scenario: 不存在的游标

- **WHEN** `before` 指向不存在的消息 id
- **THEN** 返回 400 `invalid_cursor`

### Requirement: 消息修改与删除权限

系统 SHALL 仅允许消息发送者本人或管理员修改、删除消息。修改 MUST 更新 `edited_at`。删除
MUST 硬删除记录并在事件日志追加墓碑事件。非发送者且非管理员 MUST 收到 403。

#### Scenario: 作者编辑

- **WHEN** 发送者修改自己的消息内容
- **THEN** 返回更新后的消息，`edited_at` 非空

#### Scenario: 他人编辑

- **WHEN** 非发送者、非管理员尝试修改
- **THEN** 返回 403，内容不变

#### Scenario: 删除写入墓碑

- **WHEN** 发送者删除自己的消息
- **THEN** 消息从列表中消失，`channel_events` 新增一条 `message.delete`

### Requirement: 幂等写入

系统 SHALL 接受可选的 `client_msg_id`。当同一 `(channel_id, sender_id, client_msg_id)` 已
存在时，系统 MUST 返回已有消息且 MUST NOT 再次写入消息或事件。

#### Scenario: 重试不重复

- **WHEN** 同一身份用同一 `client_msg_id` 连续发送两次相同内容
- **THEN** 只有一条消息，两次响应返回相同消息 `id`，`channel_events` 只增加一条 `message.create`

#### Scenario: 不同身份同键

- **WHEN** 身份 A 与身份 B 在同一频道使用相同的 `client_msg_id`
- **THEN** 两条消息都创建成功

### Requirement: 附件与嵌入

系统 SHALL 保存消息的 `embeds` 与 `attachments` 元数据。`attachments` 中的 `url` MUST 以
`/api/chat/files/` 开头，否则 MUST 返回 400。本能力 MUST NOT 提供频道专用的文件上传接口。

#### Scenario: 引用已上传附件

- **WHEN** 消息携带 `attachments: [{"url":"/api/chat/files/cv1/a.pdf", ...}]`
- **THEN** 消息创建成功，读取时附件元数据原样返回

#### Scenario: 外部链接被拒绝

- **WHEN** 附件 `url` 为 `https://example.com/a.pdf`
- **THEN** 返回 400，不写入消息

#### Scenario: 超量附件

- **WHEN** 单条消息附件数量超过 20
- **THEN** 返回 400，不写入消息

### Requirement: 事件日志

频道内每一次频道变更与消息变更 SHALL 在同一事务内追加一条 `channel_events` 记录，包含
单调递增的 `seq`、`type`、可选 `channel_id` 与 JSON `payload`。事件日志 MUST 与业务数据
同事务提交；广播 MUST 发生在事务提交之后。`channel_events.channel_id` MUST NOT 受外键
约束，以保留频道删除后的墓碑。

#### Scenario: 事件与消息同事务

- **WHEN** 消息写入因约束失败回滚
- **THEN** 不存在对应的 `message.create` 事件，也不产生广播

#### Scenario: 频道删除后墓碑保留

- **WHEN** 频道被删除
- **THEN** 该频道的消息被级联删除，`channel_events` 中的历史事件与 `channel.delete` 事件仍可查询

#### Scenario: 事件游标单调

- **WHEN** 连续创建多条消息
- **THEN** 对应事件的 `seq` 严格递增，且与提交顺序一致

### Requirement: 错误响应

频道接口的 4xx/5xx 响应 SHALL 使用 `{"code": "...", "message": "..."}` 结构，并 MUST 使用
语义化 `code`（如 `identity_required`、`invalid_cursor`、`forbidden`、`not_found`）。响应 MUST NOT 包含 SQL 语句、文件路径或堆栈。

#### Scenario: 频道不存在

- **WHEN** 请求不存在的频道
- **THEN** 返回 404 与 `{"code":"not_found"}`

#### Scenario: 越权

- **WHEN** 非所有者删除频道
- **THEN** 返回 403 与 `{"code":"forbidden"}`

#### Scenario: 数据库异常

- **WHEN** 查询因数据库错误失败
- **THEN** 返回 500 与通用 `code`，日志中记录详细原因
