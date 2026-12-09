# Spec Delta

## Purpose

为频道提供可随用户规模增长的实时传输：握手协商版本与身份，事件携带持久游标，断线恢复走
增量同步而不是连接态缓冲；推送是可丢失的提示，服务端在客户端落后时明确要求重新同步。
本能力 MUST NOT 依赖 Discord 的 opcode、HELLO/HEARTBEAT、RESUME 或 INVALID_SESSION 语义。

## ADDED Requirements

### Requirement: 握手与版本协商

WebSocket 连接建立后，客户端 MUST 在 10 秒内发送 `hello`，包含协议版本 `v`、`identity_id`，
可选 `device_id` 与 `since`。当前版本 MUST 为 `1`。超时 MUST 以 `4004` 关闭；版本不支持
MUST 以 `4002` 关闭。握手成功后服务端 MUST 发送 `ready`，包含 `identity_id`、`device_id`
与当前事件游标 `seq`。

#### Scenario: 正常握手

- **WHEN** 客户端发送 `{"v":1,"type":"hello","identity_id":"ui_a","device_id":"web-1","since":128}`
- **THEN** 服务端返回 `ready`，`seq` 为当前最新事件游标

#### Scenario: 版本不支持

- **WHEN** 客户端发送 `v: 2`
- **THEN** 服务端以 `4002 unsupported_version` 关闭连接，不推送任何业务事件

#### Scenario: 未握手

- **WHEN** 连接建立后 10 秒内未收到 `hello`
- **THEN** 服务端以 `4004 hello_timeout` 关闭连接

### Requirement: 身份与关闭语义

WebSocket 的 `identity_id` MUST 来自查询参数并在握手时校验。缺失或非法 MUST 以
`4003 invalid_identity` 关闭。鉴权在连接生命周期内失效时，服务端 MUST 发送
`{"type":"error","code":"auth_expired"}` 后以 `4001` 关闭。正常关闭 MUST 使用 `1000`。

#### Scenario: 缺少身份

- **WHEN** 连接 `/api/channels/ws` 时未提供 `identity_id`
- **THEN** 服务端以 `4003` 关闭

#### Scenario: 鉴权过期

- **WHEN** 连接期间对应身份被删除或被禁用
- **THEN** 服务端发送 `auth_expired` 并以 `4001` 关闭，客户端重新握手

#### Scenario: 客户端主动断开

- **WHEN** 客户端发送 WebSocket close
- **THEN** 服务端释放订阅与发送队列，不向其他连接广播断开事件

### Requirement: 事件信封与持久游标

每条持久事件 SHALL 使用 `{"seq": <int>, "type": "<string>", "channel_id": "<id|null>",
"data": {...}}` 信封。`seq` MUST 来自 `channel_events.seq`，在同一工作区内单调递增。临时
事件 MUST 省略 `seq`。客户端 MUST 能忽略未知 `type` 与未知 `data` 字段。

#### Scenario: 持久事件带游标

- **WHEN** 频道产生一条新消息
- **THEN** 推送事件为 `{"seq":N,"type":"message.create","channel_id":"ch_1","data":{...}}`，`N` 与该消息在事件表中的 `seq` 一致

#### Scenario: 临时事件无游标

- **WHEN** 某个身份正在输入
- **THEN** 推送事件为 `{"type":"typing.start","channel_id":"ch_1","data":{...}}`，不含 `seq`

#### Scenario: 未知事件

- **WHEN** 服务端推送客户端不认识的 `type`
- **THEN** 客户端忽略该事件且连接保持，不产生错误

### Requirement: 实时推送与订阅

连接建立后服务端 SHALL 推送该工作区的频道与消息事件。客户端 MAY 通过
`subscribe` / `unsubscribe` 提交 `channel_ids` 调整订阅集合；`subscribe` 为空数组 MUST 表示
订阅全部频道。订阅 MUST 仅用于**收窄**推送范围，MUST NOT 作为授权依据。订阅不存在或不可见
的频道 MUST 返回 `error` 事件且 MUST NOT 中断连接。

#### Scenario: 默认订阅全部

- **WHEN** 客户端握手未发送 `subscribe`
- **THEN** 任意可见频道的新消息都会推送到该连接

#### Scenario: 收窄订阅

- **WHEN** 客户端发送 `{"type":"subscribe","channel_ids":["ch_1"]}`
- **THEN** 只有 `ch_1` 的后续事件被推送，其他频道的事件被过滤

#### Scenario: 取消订阅

- **WHEN** 客户端先订阅 `ch_1`、`ch_2`，再发送 `unsubscribe` 移除 `ch_2`
- **THEN** `ch_2` 的新事件不再推送，`ch_1` 不受影响

#### Scenario: 订阅不存在频道

- **WHEN** 客户端订阅不存在的 `ch_404`
- **THEN** 服务端返回 `error` 事件，连接继续工作

#### Scenario: 订阅不能提权

- **WHEN** 客户端订阅一个自身不可见的频道
- **THEN** 服务端返回 `error` 事件，该频道的事件既不推送也不出现在 `sync` 结果中

### Requirement: 可见性过滤

服务端 SHALL 在推送、回放与 `sync` 之前应用当前可见性判定。可见性变化 MUST 以 per-identity
的 `channel.added` / `channel.removed` 事件传递，这两类事件 MUST 只推送给目标身份，
MUST 写入事件日志供其 `sync` 补齐。身份失去可见性后 MUST NOT 再收到该频道的事件。

#### Scenario: 失去可见性即停推

- **WHEN** 身份 A 对频道 C 的可见性被收回
- **THEN** A 收到 `channel.removed`，之后 C 的事件不再推送给 A

#### Scenario: 恢复时不泄露历史

- **WHEN** A 带着收回之前的 `since` 重连
- **THEN** 服务端按当前可见性过滤，不补发 C 在收回之后产生的事件

#### Scenario: 获得可见性

- **WHEN** 身份 B 获得频道 C 的可见性
- **THEN** B 收到 `channel.added`，可通过 `sync` 补齐 C 的增量

#### Scenario: v1 恒可见

- **WHEN** 以 v1 可见性实现（全员可见）运行
- **THEN** 过滤是空操作，不产生 `channel.added` / `channel.removed`

### Requirement: 断线恢复

握手携带 `since` 时，服务端 MUST 先注册订阅并缓冲实时事件，再从 `channel_events` 读取
`seq > since` 的事件按序发送，随后丢弃缓冲中 `seq` 不大于已回放最大值的事件并切换为实时
推送。恢复 MUST NOT 依赖进程内的 per-session 环形缓冲。

#### Scenario: 短暂断线

- **WHEN** 客户端上次收到 `seq=128`，重连时发送 `since=128`
- **THEN** 服务端按序补发 `129..=当前` 的事件，然后推送后续实时事件，不重复、不遗漏

#### Scenario: 进程重启后恢复

- **WHEN** 服务端进程重启，客户端带原 `since` 重连
- **THEN** 仍能补齐断线期间的事件，因为游标来自持久表而非内存缓冲

#### Scenario: 回放期间的实时事件

- **WHEN** 回放过程中新事件写入并广播
- **THEN** 该事件要么出现在回放序列中，要么在切换到实时后推送一次，客户端不会收到两次

### Requirement: 增量同步接口

系统 SHALL 提供 `GET /api/channels/sync?since=<seq>&limit=<n>`，返回 `seq` 之后的持久事件、
`next` 游标与 `has_more`。`limit` MUST 有上限。当 `since` 早于事件保留范围时 MUST 返回
410 `sync_expired` 并携带 `oldest_seq`。该接口 MUST 与 WebSocket 使用同一数据源与同一事件
结构。

#### Scenario: 按游标拉取

- **WHEN** 请求 `sync?since=128`
- **THEN** 返回 `seq > 128` 的事件、`next` 为最后一条事件的 `seq`，事件结构与 WS 推送一致

#### Scenario: 游标过期

- **WHEN** 请求的 `since` 早于当前保留的最早事件前一条
- **THEN** 返回 410 `sync_expired` 与 `oldest_seq`

#### Scenario: 分页拉取

- **WHEN** 待补事件多于 `limit`
- **THEN** 返回 `has_more: true`，客户端用 `next` 继续拉取直到 `false`

### Requirement: 背压与降级

每条连接 MUST 使用有界发送队列。队列满时服务端 MUST 丢弃新事件、标记该连接落后，并 MUST
补发一次 `{"type":"sync.required","reason":"lagging","seq":<当前游标>}`。服务端 MUST NOT
为慢连接无界缓冲事件，也 MUST NOT 阻塞写入或其他连接的推送。

#### Scenario: 慢客户端

- **WHEN** 某连接长时间不读取，发送队列达到容量上限
- **THEN** 服务端丢弃后续事件并向该连接发送一次 `sync.required`，其他连接不受影响

#### Scenario: 客户端按提示补齐

- **WHEN** 客户端收到 `sync.required`
- **THEN** 它调用 `sync?since=<本地最后 seq>` 补齐，并从 `next` 继续接收实时事件

#### Scenario: 恢复后不重复

- **WHEN** 丢弃期间的事件已通过 `sync` 补齐
- **THEN** 客户端按 `seq` 去重，界面不出现重复消息

### Requirement: 临时事件

`typing` 等临时事件 MUST NOT 写入 `channel_events`，MUST 允许丢失，MUST 携带
`expires_in_ms`。服务端 MUST NOT 为临时事件提供补发。同一 `(channel, identity)` 的
`typing.start` 广播 MUST 限频。

#### Scenario: 输入中提示

- **WHEN** 身份 A 发送 `{"type":"typing","channel_id":"ch_1"}`
- **THEN** 其他订阅者收到 `typing.start`，其中 `expires_in_ms` 为 5000

#### Scenario: 输入中不落库

- **WHEN** 触发任意多次 `typing`
- **THEN** `channel_events` 不增加记录

#### Scenario: 限频

- **WHEN** 同一身份在 2 秒内重复发送 `typing`
- **THEN** 服务端最多广播一次

### Requirement: 事件保留与过期

系统 SHALL 按 `ACTFORCE_CHANNELS_EVENT_RETENTION_DAYS`（默认 30 天，`0` 表示不清理）清理
过期事件。清理 MUST 原子删除、MUST NOT 影响业务表。清理后 MUST 通过 `oldest_seq` 使旧游标
返回 `sync_expired`。

#### Scenario: 清理过期事件

- **WHEN** 保留期为 30 天且存在 40 天前的事件
- **THEN** 清理任务删除这些事件，消息与频道数据不受影响

#### Scenario: 关闭清理

- **WHEN** 环境变量设为 `0`
- **THEN** 不执行任何事件清理

#### Scenario: 清理后旧游标

- **WHEN** 客户端持有清理前很久的 `since`
- **THEN** `sync` 与 WS 恢复都返回/触发 `sync_expired`，客户端重新引导

### Requirement: 不依赖连接态状态

实时能力 MUST NOT 依赖连接本地状态来回答"漏了什么"。服务端 MUST NOT 使用 per-session 序列
号、per-session 环形缓冲或 `RESUME` 语义。任一进程实例 MUST 能仅凭 `channel_events` 与
`since` 为任意客户端提供恢复。

#### Scenario: 换实例恢复

- **WHEN** 客户端先连实例 A，断开后连实例 B 并携带同一 `since`
- **THEN** 实例 B 能补齐相同的事件序列

#### Scenario: 无会话迁移

- **WHEN** 部署为多实例且未启用连接亲和
- **THEN** 协议层不要求迁移会话状态，只需共享事件数据与转发机制
