# Spec Delta

## Purpose

定义客服频道的外部连接器：能力声明、入站归一化与幂等、出站投递队列、凭据安全、
邮件实现，以及「双向」这一硬性约束。第一阶段实现 `email` 与 `web_widget`，
飞书与企业微信只在本能力的模型内预留（实现见后续变更）。

## ADDED Requirements

### Requirement: 连接器模型

系统 SHALL 以「连接器」表示一个外部渠道实例，字段包含 provider、所属收件箱、非敏感配置、
加密后的凭据、启用状态与健康信息。一个收件箱 MUST 支持多个连接器。
provider MUST 来自受支持集合，且 MUST 在服务端校验。

#### Scenario: 一个收件箱多个连接器

- **WHEN** 同一收件箱同时添加一个邮件连接器与一个 widget 连接器
- **THEN** 两者都创建成功，工单按来源区分，互不影响

#### Scenario: 未知 provider

- **WHEN** 提交 `provider = "telegram"`
- **THEN** 返回 400 `unknown_provider`，不创建连接器

### Requirement: 双向约束

连接器 MUST 同时具备入站与出站能力。系统 MUST NOT 注册或提供只能入站的通用 Webhook
连接器。provider 回调端点（如 `/api/support/hooks/*`）MUST 只作为双向渠道的传输入口，
且 MUST 具备把回复回写到该 provider 的能力。

#### Scenario: 拒绝单向 Webhook

- **WHEN** 尝试注册 `provider = "webhook"`
- **THEN** 返回 400 `unidirectional_not_supported`

#### Scenario: 回调端点必须有回写能力

- **WHEN** 某 provider 的连接器被启用
- **THEN** 该 provider 的实现同时支持发送消息；只有入站实现的 provider 不允许启用

### Requirement: 入站归一化

所有 provider 的入站消息 MUST 归一化为统一结构，包含：连接器 id、外部消息 id、外部会话键、
联系人标识、正文、附件、主题、被回复的外部消息 id 与发送时间。归一化 MUST 在落库之前完成；
落库路径 MUST 与内部消息共用 `channel_messages` 与 `channel_events`：外部消息 MUST 写入
对应工单线程（`thread_id` 非空），事件 MUST 携带 `channel_id = inbox` 与 `data.thread_id`。

#### Scenario: 不同渠道同形落库

- **WHEN** 邮件与 widget 各收到一条消息
- **THEN** 两条消息都写入 `channel_messages`，`sender_kind = contact`，`thread_id` 指向各自工单，
  并通过同一事件日志广播

### Requirement: 入站幂等

系统 SHALL 以「连接器 + 外部消息 id」作为业务级幂等键，并同时写入
`client_msg_id = "{provider}:{external_message_id}"`。重复投递 MUST 返回既有消息，
MUST NOT 新增消息、事件或联系人。

#### Scenario: 重复回调

- **WHEN** provider 对同一条外部消息回调两次
- **THEN** 只有一条消息，事件日志只有一条 `message.create`

#### Scenario: 并发重复

- **WHEN** 两个 worker 同时处理同一条外部消息
- **THEN** 只有一个成功写入，另一个返回既有消息，不产生重复

### Requirement: 外部线程映射

系统 SHALL 维护「外部会话键 → 工单」的映射，同一外部线程 MUST 归入同一工单。
邮件 MUST 优先使用 `In-Reply-To` / `References` 匹配；无法匹配时 SHALL 回退到
「归一化主题 + 发件人 + 时间窗」；仍无法匹配才新建工单。

#### Scenario: 回复归入原工单

- **WHEN** 客户回复一封已有工单的邮件
- **THEN** 新消息进入原工单，不新建工单

#### Scenario: 主题被改写

- **WHEN** 客户把主题改成完全不同的内容（无引用头）
- **THEN** 创建新工单，并在新工单上记录原主题作为参考

### Requirement: 出站投递队列

系统 SHALL 使用独立投递队列持久化每条待发消息，状态 MUST 为
`pending` / `sending` / `sent` / `failed` / `dead`。投递 MUST 为至少一次，
失败 MUST 指数退避重试，超过次数或时限 MUST 进入 `dead` 并产生一条内部系统消息。
同一工单同一时刻 MUST 最多有一个在途投递。

#### Scenario: 成功投递

- **WHEN** 投递返回成功
- **THEN** 队列行置为 `sent`，记录 `sent_at`，不重复投递

#### Scenario: 失败重试后成功

- **WHEN** 前两次投递失败、第三次成功
- **THEN** `attempts = 3`，状态最终为 `sent`，客户只看到一条消息

#### Scenario: 死信

- **WHEN** 投递连续失败达到上限
- **THEN** 状态为 `dead`，坐席在工单内看到可重试的系统消息

#### Scenario: 同工单串行

- **WHEN** 同一工单有两条待发消息
- **THEN** 第二条在第一条结束（成功或失败）之后才开始投递

#### Scenario: 悬挂回收

- **WHEN** 进程在 `sending` 状态崩溃后重启
- **THEN** 超过锁超时的行被回收为 `pending` 并重新投递

### Requirement: 凭据安全

连接器凭据 MUST 加密后存储，MUST NOT 以明文出现在数据库、API 响应、日志或
`last_error` 中。API 读取 MUST 只返回「是否已配置」。修改凭据 MUST 支持字段级覆盖。

#### Scenario: 读取脱敏

- **WHEN** 请求 `GET /api/support/connectors/{id}`
- **THEN** 凭据字段返回占位符，不含明文

#### Scenario: 字段级更新

- **WHEN** 只提交 `smtp.port` 而未提交密码
- **THEN** 端口被更新，密码保持原值

#### Scenario: 错误信息不含凭据

- **WHEN** SMTP 认证失败
- **THEN** `last_error` 只描述失败类型，不回显用户名密码

### Requirement: 邮件入站

邮件连接器 SHALL 通过 IMAP over TLS 拉取邮件，MUST 使用 UID 与 `UIDVALIDITY` 维护游标，
MUST 以 `BODY.PEEK[]` 读取以避免改变已读状态。MUST 支持 MIME 多部分、编码字、
HTML 转纯文本与附件落盘。单封与单附件 MUST 有体积上限，超限 MUST 记录系统备注而非丢弃。

#### Scenario: 增量拉取

- **WHEN** 邮箱新增一封邮件
- **THEN** 只有新邮件被处理，已处理的 UID 不重复拉取

#### Scenario: 已读状态不变

- **WHEN** 系统拉取一封未读邮件
- **THEN** 该邮件在邮箱中仍为未读

#### Scenario: HTML 邮件

- **WHEN** 邮件只有 `text/html` 正文
- **THEN** 系统提取纯文本并保留链接地址

#### Scenario: 附件超限

- **WHEN** 附件超过上限
- **THEN** 消息仍创建，附件不入库，工单内出现系统备注

### Requirement: 邮件出站与线程头

邮件出站 SHALL 使用连接器配置的 SMTP，MUST 设置 `Message-ID`，并在回复时设置
`In-Reply-To` 与 `References`。自动化回复 MUST 带 `Auto-Submitted: auto-replied`。
`From` MUST 是已配置的地址，否则 MUST 返回错误而非静默改写。

#### Scenario: 回复保持线程

- **WHEN** 坐席回复一封邮件
- **THEN** 发出的邮件 `In-Reply-To` 指向最近一条入站邮件的 `Message-ID`

#### Scenario: 自动回复标记

- **WHEN** FAQ 自动回复一封邮件
- **THEN** 邮件包含 `Auto-Submitted: auto-replied`

#### Scenario: 发件地址未配置

- **WHEN** 连接器没有可用的发件地址
- **THEN** 发件返回 400，不写投递队列

### Requirement: 循环与自动回复防护

系统 MUST 检测 `Auto-Submitted`、`Precedence: bulk|junk`、`List-Id`、
`X-Auto-Response-Suppress` 等自动回复与批量邮件特征，命中时 MUST NOT 建单、
MUST NOT 自动回复，只记录系统备注。系统 MUST 忽略退信（`multipart/report`、
`postmaster`、`Mailer-Daemon`）与自身发出的消息。

#### Scenario: 对方自动回复

- **WHEN** 收到带 `Auto-Submitted: auto-replied` 的邮件
- **THEN** 不新建工单、不自动回复，记录系统备注

#### Scenario: 自身回环

- **WHEN** 收到本系统发出的邮件副本
- **THEN** 消息被丢弃，不产生工单

### Requirement: 拉模式与推送模式并存

连接器 MUST 支持两种入站驱动：推送（`handle_hook`）与拉取（`poll`）。
拉取型 MUST 持久化游标，且回调丢失 MUST NOT 导致消息永久丢失。
推送型 MUST 在平台要求的时间内先 ACK 再异步处理。

#### Scenario: 拉取型游标持久化

- **WHEN** 拉取型连接器处理完一批消息
- **THEN** 游标落库；进程重启后从游标继续，不重复、不丢失

#### Scenario: 推送型快速 ACK

- **WHEN** 平台回调要求 3 秒内响应
- **THEN** 服务端先返回成功再异步处理，处理失败不影响 ACK

### Requirement: 健康检查与限流

系统 SHALL 提供连接器连通性测试接口，并记录最近入站/出站时间、连续失败次数与最后错误。
入站处理 MUST 有速率上限，超限 MUST 延迟处理而非丢弃。

#### Scenario: 测试连接

- **WHEN** 请求 `POST /api/support/connectors/{id}/test`
- **THEN** 返回连通性结果与耗时，不返回凭据

#### Scenario: 连续失败标记

- **WHEN** 连续失败达到阈值
- **THEN** 连接器 `status = error`，并在收件箱设置页提示

#### Scenario: 突发入站

- **WHEN** 单轮拉取到超过批量上限的邮件
- **THEN** 按上限分批处理，剩余留到下一轮，不丢弃

### Requirement: 能力声明驱动校验

连接器 MUST 声明能力（附件、线程、输入中、已读回执、最大消息字节）。
业务层 MUST 依据能力拒绝不支持的操作，MUST NOT 依据 provider 名称分支。

#### Scenario: 不支持附件的渠道

- **WHEN** 向无附件能力的连接器发送带附件的消息
- **THEN** 返回 400 `attachment_not_supported`，不入队

#### Scenario: 超长消息

- **WHEN** 消息超过该连接器的最大字节数
- **THEN** 返回 400 `message_too_large`，不入队

### Requirement: 能力授权

连接器 MUST 受 entitlement 约束。`support.basic`、`connector.email`、
`connector.web_widget` MUST 在社区版可用；IM 类连接器 MUST 由授权特性控制。
未授权时创建连接器 MUST 返回 403 `feature_not_entitled`。

#### Scenario: 社区版可用邮件

- **WHEN** 社区版创建邮件连接器
- **THEN** 创建成功

#### Scenario: 未授权渠道

- **WHEN** 未授权的构建创建 IM 连接器
- **THEN** 返回 403 `feature_not_entitled`，不写库
