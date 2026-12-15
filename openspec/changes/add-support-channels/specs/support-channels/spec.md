# Spec Delta

## Purpose

> **口径已修订（以实际迁移与 `docs/support-channels.md` 为准）**：`0007_support` 已简化为
> 4 张表中性命名（`connectors` / `external_contacts` / `support_cases` / `outbox`）+
> `channels.settings`（收件箱设置）+ `channel_messages.external_id`；不在 `support_` 前缀下
> 建 inbox/agents/refs/faq 表，也没有坐席/ACL（工作区可见）。工单状态只有 `open` / `closed`
> （以 `closed_at` 判定）。连接器与邮件行为以 `add-email-connector` 为准。

把「客服」做成频道的一种一等类型：一个客服收件箱（inbox）挂多个外部连接器，每个外部会话
是一个工单（case），工单的消息复用既有 `channel_messages`。本能力只描述客服域的数据、
权限、应答策略与 HTTP 契约；连接器实现见 `channel-connectors`，公开嵌入端见 `support-widget`。

## ADDED Requirements

### Requirement: 客服频道类型

系统 SHALL 支持 `channels.kind = 'support'`（收件箱），并按 `channel-kinds` 的能力矩阵声明
`channel_messages = threads_only`、`threads = posts`、`presentation = thread_list`。
收件箱 MUST NOT 接受频道消息。工单 MUST 是收件箱下的线程（`threads.channel_id = inbox`），
`support_cases` MUST 以 `thread_id` 作为主键；收件箱设置 MUST 存在 `channels.settings` 中
（`SupportSettings`）。系统 MUST NOT 新增 `support_case` 频道类型。

#### Scenario: 创建收件箱

- **WHEN** 已识别身份提交 `POST /api/channels` 且 `{kind:"support", name:"售前咨询"}`
- **THEN** 返回 200，`channels` 新增一条 `kind='support'` 记录；创建路径 MUST NOT 有任何
  support 专属入口或前置凭证（`public_key` 已移除）

#### Scenario: 收件箱不接受频道消息

- **WHEN** 向 `kind='support'` 的频道主时间线写消息
- **THEN** 返回 400 `use_thread_endpoint`，不写入消息与事件

#### Scenario: 工单是线程

- **WHEN** 外部消息进入收件箱
- **THEN** 创建（或复用）一条属于该收件箱的线程，`support_cases.thread_id` 与之一致，
  `channels` 行数不变

### Requirement: 外部联系人与身份隔离

外部联系人 SHALL 存放在 `external_contacts`，按 `(channel_id, external_key)` 唯一。
联系人 MUST NOT 写入 `user_identities`，MUST NOT 获得工作区身份或工作区可见性。
外部消息的 `sender_kind` MUST 为 `contact`，`sender_id` MUST 为联系人 id。

#### Scenario: 同一邮箱复用联系人

- **WHEN** 同一发件人地址向同一收件箱连发两封邮件
- **THEN** 只存在一个联系人记录，两封邮件的 `sender_id` 相同

#### Scenario: 联系人不是工作区成员

- **WHEN** 外部联系人发来消息后，普通工作区身份请求 `GET /api/channels`
- **THEN** 响应中不包含该联系人或其工单，`user_identities` 也不新增该联系人

### Requirement: 工单生命周期

系统 SHALL 持久化工单的 `channel_id`、`contact_id`、`connector_id`、`subject`、
`last_activity_at`、`closed_at`、`close_reason`。工单状态由 `closed_at` 派生：
`closed_at IS NULL` 为 `open`，否则为 `closed`（接口上的 `status` 为派生字段）。
工单 MUST 支持按收件箱与状态分页查询；同一联系人同一收件箱 MUST 至多一条打开工单
（部分唯一索引保证）。

#### Scenario: 关闭工单

- **WHEN** 提交 `PATCH /api/support/cases/{id}` 且 `status = "closed"`
- **THEN** 返回 200，`closed_at` 非空、`close_reason = "manual"`

#### Scenario: 重开工单

- **WHEN** 对已关闭工单提交 `status = "open"`
- **THEN** 返回 200，`closed_at` 与 `close_reason` 清空

#### Scenario: 非法状态

- **WHEN** `PATCH /api/support/cases/{id}` 提交 `status = "done"`
- **THEN** 返回 400 `invalid_status`，工单不变

#### Scenario: 重复打开工单

- **WHEN** 同一联系人已有打开工单时再次建单
- **THEN** 返回 409 `open_case_exists`

### Requirement: 可见性与管理权限

收件箱与工单按普通频道语义**工作区可见**（无坐席名单/ACL）；修改与删除收件箱 MUST 限
owner 或管理员。设置拆为 `settings` / `agent` / `appearance` 三节，MUST 分别通过
`PATCH /api/channels/{id}/settings|agent|appearance` 字段级修改（`null` 删除键回到默认）；
`PATCH /api/channels/{id}` 携带 `settings` MUST 返回 400 `use_settings_endpoint`。

#### Scenario: 工作区成员可见

- **WHEN** 工作区成员请求 `GET /api/channels`
- **THEN** 返回包含全部 `kind='support'` 频道在内的频道列表

#### Scenario: 非 owner 不能改收件箱

- **WHEN** 非 owner 且非管理员请求 `PATCH /api/channels/{id}/settings`（或 `/agent`、`/appearance`）
- **THEN** 返回 403

#### Scenario: 通用频道接口不改设置

- **WHEN** 对 support 频道调用 `PATCH /api/channels/{id}` 且携带 `settings`
- **THEN** 返回 400 `use_settings_endpoint`

### Requirement: 统一发件路径

客服工单的对外消息 MUST 只通过 `POST /api/support/cases/{id}/messages` 发送，该接口 MUST 在
同一事务内写入消息并创建一条投递任务。通用 `POST /api/threads/{tid}/messages` 对
`kind='support'` 的频道 MUST 返回 400 `use_support_endpoint`。内部备注 MUST 使用
`POST /api/support/cases/{id}/notes`，以 `sender_kind='system'` 保存且 MUST NOT 产生投递任务。

#### Scenario: 通用线程接口被拒绝

- **WHEN** 坐席向客服工单线程调用 `POST /api/threads/{tid}/messages`
- **THEN** 返回 400 `use_support_endpoint`，不写消息、不入队

#### Scenario: 频道接口被拒绝

- **WHEN** 向收件箱频道调用 `POST /api/channels/{id}/messages`
- **THEN** 返回 400 `use_thread_endpoint`，不写消息

#### Scenario: 发件原子性

- **WHEN** 发件请求成功返回 200
- **THEN** 消息存在且对应投递任务存在；任一步失败则两者都不存在

#### Scenario: 内部备注不外发

- **WHEN** 坐席写入一条内部备注
- **THEN** 备注出现在工单消息列表，`sender_kind='system'`，且不存在对应投递任务

### Requirement: FAQ 与命中判定

系统 SHALL 支持按收件箱维护 FAQ（问题、答案、标签、语言、启用状态、命中计数）。
FAQ 检索 MUST 使用分词后的全文索引。命中 MUST 同时满足「最高分 ≥ 收件箱阈值」与
「领先次优 ≥ 0.15」；命中后 MUST 直接使用模板回复并累加命中计数。

#### Scenario: 高分命中直接回复

- **WHEN** 客户问题与某条 FAQ 的匹配分超过阈值且明显领先
- **THEN** 系统直接发送 FAQ 答案，`source = faq`，不调用 agent

#### Scenario: 低分不自动回答

- **WHEN** 最高分低于阈值，或与次优分差小于 0.15
- **THEN** 系统不发送 FAQ 答案，转入收件箱的应答策略

#### Scenario: 停用的 FAQ 不参与匹配

- **WHEN** 一条 FAQ 被置为 `enabled = 0`
- **THEN** 它不出现在检索结果中

### Requirement: 应答策略

收件箱 SHALL 有 `auto_reply` 策略，取值 `off` / `faq_only` / `all`，默认 `faq_only`。
`off` MUST NOT 产生任何对外自动回复；`faq_only` MUST 在 FAQ 未命中时只通知坐席；
`all` MUST 在 FAQ 未命中时调用 agent。agent 产出的处理 MUST 由工单 `mode` 决定：
`ai` 直接发送、`draft` 存草稿等待人工确认、`human` 不调用 agent。

#### Scenario: 默认不自动乱答

- **WHEN** 新建收件箱且未显式配置
- **THEN** `auto_reply = faq_only`，FAQ 未命中时不会自动回复

#### Scenario: 草稿模式

- **WHEN** `mode = draft` 且 agent 产出了回复
- **THEN** 消息以草稿保存，不对客户可见，坐席确认后才进入投递

#### Scenario: agent 失败降级

- **WHEN** agent 调用失败或超过 20 秒
- **THEN** 系统不产生对外消息，工单标记为需要人工，并记录失败原因（不含消息内容）

### Requirement: AI 输出护栏

自动生成的对外回复 MUST 经过长度上限（默认 4000 字）、敏感信息过滤与 markdown 白名单处理。
agent MUST 只能访问本工单上下文、本收件箱 FAQ 与白名单工具，MUST NOT 访问工作区文件、
其他工单、内部备注或任意网络地址。内部路径、工具调用轨迹与系统提示 MUST NOT 出现在对外回复中。

#### Scenario: 超长输出被截断

- **WHEN** agent 生成超过 4000 字的回复
- **THEN** 对外消息被截断到上限并在内部记录一条系统备注

#### Scenario: 内部信息不外泄

- **WHEN** agent 的输出包含工作区文件路径或工具调用轨迹
- **THEN** 这些片段被过滤，不进入对外消息

#### Scenario: 工具白名单

- **WHEN** 客服 agent 尝试调用未在白名单中的工具
- **THEN** 调用被拒绝，且该拒绝不暴露给客户

### Requirement: 统计与健康

系统 SHALL 提供按收件箱的统计：工单总数、打开数、关闭数。
每个连接器 SHALL 暴露 `status`、`last_inbound_at`、`last_outbound_at`、`last_error` 与
`consecutive_failures`。

#### Scenario: 统计可查

- **WHEN** 请求 `GET /api/channels/{id}/support/stats`
- **THEN** 返回工单量与时长指标，数值与工单记录一致

#### Scenario: 连接器故障可见

- **WHEN** 邮件连接器连续 3 次拉取失败
- **THEN** `status = error`、`consecutive_failures >= 3`，且 `last_error` 不含凭据

### Requirement: 数据删除与保留

系统 SHALL 提供联系人删除接口，删除时 MUST 级联删除其工单与消息，并保留
`channel_events` 中的墓碑事件。系统 MUST 支持按收件箱导出工单数据（JSON）。

#### Scenario: 删除联系人

- **WHEN** 管理员删除某联系人
- **THEN** 其工单与消息不可再查询，`channel_events` 中的历史事件仍保留

#### Scenario: 导出工单

- **WHEN** 请求导出某收件箱的工单
- **THEN** 返回包含工单、消息与联系人的 JSON，不含连接器凭据

### Requirement: 错误响应

客服接口的 4xx/5xx 响应 SHALL 使用 `{"code":"...","message":"..."}`，并 MUST 使用语义化
`code`（如 `not_a_conversation`、`use_support_endpoint`、`invalid_status`、`window_closed`、
`rate_limited`）。响应 MUST NOT 包含 SQL、路径、堆栈或凭据。

#### Scenario: 超出回复窗口

- **WHEN** 渠道不允许在当前时间窗内主动发消息（如微信客服 48 小时外）
- **THEN** 返回 409 `window_closed`，不写消息、不入队

#### Scenario: 未知工单

- **WHEN** 请求不存在的工单
- **THEN** 返回 404 `not_found`
