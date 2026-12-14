# Spec Delta

## Purpose

在频道内引入「线程」这一层会话：线程是独立实体，拥有自己的标识、元数据、生命周期与可见性；
消息 MUST 挂在频道主时间线或某条线程之一，二者互斥。本能力只描述线程的数据、读写路径、
生命周期、权限与实时事件；频道类型的能力声明见 `channel-kinds`。

## ADDED Requirements

### Requirement: 线程实体

系统 SHALL 持久化线程的 `id`、`channel_id`、可选 `root_message_id`、`owner_identity_id`、
`name`、`is_private`、`archived`、`locked`、`auto_archive_duration`、`settings`、
`last_message_id`、`message_count` 与时间字段。线程 `id` MUST 全局唯一且与消息 `id` 独立。
`root_message_id` MUST 属于同一频道，且 MUST NOT 被两条线程共用。

#### Scenario: 从消息开线程

- **WHEN** 身份 A 对频道 C 的消息 M 调用 `POST /api/channels/C/messages/M/thread`
- **THEN** 返回线程对象，`root_message_id = M`、`channel_id = C`、`owner_identity_id = A`

#### Scenario: 独立创建线程

- **WHEN** 提交 `POST /api/channels/C/threads` 且不带 `root_message_id`
- **THEN** 线程创建成功，`root_message_id` 为空

#### Scenario: 根消息重复开线程

- **WHEN** 对同一条消息再次创建线程
- **THEN** 返回 409 `thread_exists`，不创建第二条

#### Scenario: 根消息跨频道

- **WHEN** 用频道 C1 的消息作为频道 C2 的线程根
- **THEN** 返回 400 `invalid_root_message`

### Requirement: 消息归属互斥

每条消息 MUST 属于频道主时间线（`thread_id IS NULL`）或某条线程（`thread_id = tid`）之一。
向线程写消息 MUST 写入该线程的 `thread_id`，MUST NOT 同时出现在主时间线。

#### Scenario: 线程消息不出现在主时间线

- **WHEN** 线程 T 内有一条消息
- **THEN** `GET /api/channels/{channel}/messages` 不返回它

#### Scenario: 主时间线消息不在线程内

- **WHEN** 频道主时间线有一条消息
- **THEN** `GET /api/threads/{tid}/messages` 不返回它

#### Scenario: 线程消息写入计数

- **WHEN** 向线程写入一条消息
- **THEN** 该线程 `message_count` 加一、`last_message_id` 更新为最新消息

### Requirement: 主时间线隔离

频道主时间线查询 MUST 只返回 `thread_id IS NULL` 的消息，MUST 按 `(sort_key, id)` 排序。
线程查询 MUST 只返回该线程的消息，MUST 使用 `(thread_id, sort_key, id)` 索引路径。

#### Scenario: 论坛式频道主时间线为空

- **WHEN** 频道的消息策略为 `threads_only` 且已有 10 个线程
- **THEN** 主时间线返回空数组，线程列表返回 10 条

### Requirement: 线程分页与游标

`GET /api/threads/{tid}/messages` SHALL 支持 `limit`（默认 50，上限 100）、`before`、`after`。
游标 MUST 校验属于该线程；不属于时 MUST 返回 400 `invalid_cursor`。
`before` 与 `after` MUST NOT 同时提供。

#### Scenario: 线程内翻页

- **WHEN** 用线程内某条消息作为 `before`
- **THEN** 只返回该线程更早的消息，按正序排列

#### Scenario: 跨线程游标

- **WHEN** 用线程 A 的消息 id 作为线程 B 的 `before`
- **THEN** 返回 400 `invalid_cursor`

#### Scenario: 跨频道游标

- **WHEN** 用频道主时间线消息 id 作为线程的游标
- **THEN** 返回 400 `invalid_cursor`

### Requirement: 线程生命周期

线程 SHALL 支持归档、锁定与自动归档。`auto_archive_duration` MUST 属于
`60` / `1440` / `4320` / `10080`（分钟）。归档线程 MUST 只读；`locked` 线程 MUST 拒绝新消息。
向未锁定的归档线程发送消息 MUST 自动取消归档。

#### Scenario: 自动归档

- **WHEN** 线程超过 `auto_archive_duration` 没有新消息
- **THEN** 线程变为 `archived = true`，`archived_at` 非空，并产生 `thread.update` 事件

#### Scenario: 唤醒归档线程

- **WHEN** 向已归档且未锁定的线程发送消息
- **THEN** 消息写入成功，线程 `archived = false`，产生 `thread.update` 事件

#### Scenario: 锁定线程

- **WHEN** 向 `locked = true` 的线程发送消息
- **THEN** 返回 409 `thread_locked`，不写消息、不写事件

#### Scenario: 非法归档时长

- **WHEN** 提交 `auto_archive_duration = 120`
- **THEN** 返回 400 `invalid_auto_archive_duration`

### Requirement: 线程列表

`GET /api/channels/{id}/threads` SHALL 返回该频道的线程，按 `updated_at` 倒序，
默认排除归档线程，`?include_archived=1` 时一并返回。列表 MUST 支持 `before` 游标分页。
频道不可见时 MUST 返回 404。

#### Scenario: 默认不含归档

- **WHEN** 频道有 3 条活跃线程与 2 条归档线程
- **THEN** 默认列表返回 3 条

#### Scenario: 包含归档

- **WHEN** 请求带 `include_archived=1`
- **THEN** 返回 5 条，归档线程的 `archived` 为 true

#### Scenario: 不可见频道

- **WHEN** 身份无权查看该频道
- **THEN** 返回 404，不泄露线程数量

### Requirement: 线程可见性与私有线程

线程可见性 MUST 通过服务端统一判定。默认实现 MUST 继承频道可见性。
`is_private = 1` 的线程 MUST 仅对 owner、`thread_members` 与管理员可见。
被移出私有线程的身份 MUST NOT 在 `sync` 或 WebSocket 中再收到该线程的事件。

#### Scenario: 继承频道

- **WHEN** 身份可查看频道 C
- **THEN** 该身份可查看 C 下所有公开线程

#### Scenario: 私有线程隔离

- **WHEN** 身份 B 不在私有线程的成员列表
- **THEN** `GET /api/threads/{tid}` 返回 404，消息接口同样返回 404

#### Scenario: 移除成员后不再补发

- **WHEN** 成员被移出私有线程后带旧 `since` 请求 `sync`
- **THEN** 该线程的事件不再返回

### Requirement: 线程权限

创建公开线程 SHALL 要求频道可见；创建私有线程 SHALL 要求频道可见，创建者成为 owner。
改名、归档、锁定、删除线程 MUST 仅允许 owner、频道 owner 或管理员。

#### Scenario: 非 owner 改名

- **WHEN** 非 owner、非频道 owner、非管理员修改线程名称
- **THEN** 返回 403 `forbidden`

#### Scenario: 管理员归档

- **WHEN** 管理员归档任意线程
- **THEN** 操作成功并产生 `thread.update` 事件

### Requirement: 实时事件与订阅

线程的创建、更新、删除 MUST 追加到 `channel_events`，事件 MUST 携带频道 `channel_id`，
`data` 中 MUST 包含 `thread_id`（`thread.create` 的 `data.id` 即线程 id）。
`subscribe` MUST 支持 `thread_ids`：空数组表示已订阅频道的全部线程。

#### Scenario: 线程事件可回放

- **WHEN** 客户端带 `since` 重连
- **THEN** 断线期间的 `thread.create` / `message.create`（含 `thread_id`）按序补齐

#### Scenario: 只订阅指定线程

- **WHEN** `subscribe` 携带 `thread_ids: ["th_1"]`
- **THEN** 客户端只收到 `th_1` 的消息事件与其他线程的元数据事件

#### Scenario: 线程删除墓碑

- **WHEN** 线程被删除
- **THEN** 产生 `thread.delete` 事件，线程消息级联删除，事件仍可回放

### Requirement: 级联与幂等

删除频道 MUST 级联删除其线程与全部消息。删除线程 MUST 级联删除该线程的消息。
线程内消息 MUST 继续使用 `client_msg_id` 幂等：同一 `(channel_id, sender_id, client_msg_id)`
只写一次。

#### Scenario: 删频道级联

- **WHEN** 删除一个含 3 条线程、20 条线程消息的频道
- **THEN** 线程与消息都不可查询，`channel_events` 保留墓碑

#### Scenario: 线程消息重试

- **WHEN** 同一身份在线程内用同一 `client_msg_id` 连发两次
- **THEN** 只有一条消息，两次返回相同 `id`

### Requirement: 迁移兼容

迁移 MUST 保留全部既有消息，`thread_id` MUST 为 NULL（落在主时间线）。
既有 `chat` / `dm` / `group_dm` 的读写行为 MUST NOT 改变；`category` MUST 继续拒绝消息。

#### Scenario: 旧数据落在主时间线

- **WHEN** 在已有 1000 条消息的库上执行迁移
- **THEN** 1000 条消息仍可按主时间线分页读出，`thread_id` 均为 NULL

#### Scenario: 回滚

- **WHEN** 执行 down 迁移
- **THEN** `threads` 与 `thread_members` 被删除，`channel_messages` 恢复 `root_id` 与 CHECK，
  消息数据不丢

### Requirement: 错误响应

线程接口的 4xx/5xx 响应 SHALL 使用 `{"code":"...","message":"..."}`，并 MUST 使用语义化
`code`（如 `thread_exists`、`invalid_root_message`、`thread_locked`、`invalid_cursor`、
`invalid_auto_archive_duration`、`use_thread_endpoint`）。响应 MUST NOT 包含 SQL、路径或堆栈。

#### Scenario: 线程不存在

- **WHEN** 请求不存在的线程
- **THEN** 返回 404 `not_found`

#### Scenario: 频道要求线程

- **WHEN** 向 `channel_messages = threads_only` 的频道调用频道消息接口
- **THEN** 返回 400 `use_thread_endpoint`
